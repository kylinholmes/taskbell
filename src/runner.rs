use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, Timelike};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

use crate::db::Database;
use crate::model::{AppSettings, LaunchMode, RunStatus, Task, TriggerKind, format_duration, now_ms};
use crate::schedule::should_fire_at_second;
use crate::win_util;

const STDERR_CAP_BYTES: usize = 64 * 1024;

#[derive(Clone)]
struct ActiveRun {
    #[allow(dead_code)]
    run_id: i64,
    pid: Arc<Mutex<Option<u32>>>,
    cancel: Arc<AtomicBool>,
    started_at: i64,
}

#[derive(Clone)]
pub struct TaskEngine {
    db: Database,
    settings: Arc<Mutex<AppSettings>>,
    running: Arc<Mutex<HashMap<i64, ActiveRun>>>,
    revision: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
}

impl TaskEngine {
    pub fn new(db: Database, settings: AppSettings) -> Self {
        Self {
            db,
            settings: Arc::new(Mutex::new(settings)),
            running: Arc::new(Mutex::new(HashMap::new())),
            revision: Arc::new(AtomicU64::new(1)),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn notify_changed(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    pub fn settings(&self) -> AppSettings {
        self.settings.lock().unwrap().clone()
    }

    pub fn update_settings(&self, new_settings: AppSettings) {
        *self.settings.lock().unwrap() = new_settings;
        self.notify_changed();
    }

    pub fn is_running(&self, task_id: i64) -> bool {
        self.running.lock().unwrap().contains_key(&task_id)
    }

    pub fn running_elapsed_ms(&self, task_id: i64) -> Option<i64> {
        let map = self.running.lock().unwrap();
        map.get(&task_id).map(|r| (now_ms() - r.started_at).max(0))
    }

    pub fn running_count(&self) -> usize {
        self.running.lock().unwrap().len()
    }

    pub fn stop_task(&self, task_id: i64) -> bool {
        let active = self.running.lock().unwrap().get(&task_id).cloned();
        let Some(active) = active else {
            return false;
        };
        active.cancel.store(true, Ordering::SeqCst);
        if let Some(pid) = *active.pid.lock().unwrap() {
            win_util::kill_process_tree(pid);
        }
        true
    }

    pub fn trigger_manual(&self, task_id: i64) -> anyhow::Result<()> {
        let task = self
            .db
            .get_task(task_id)?
            .ok_or_else(|| anyhow::anyhow!("任务不存在"))?;
        self.spawn_task(task, TriggerKind::Manual);
        Ok(())
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// Spawn the background scheduler thread (1-second precision).
    pub fn start_scheduler(&self) {
        let engine = self.clone();
        std::thread::Builder::new()
            .name("taskbell-scheduler".to_string())
            .spawn(move || {
                // Initial retention cleanup on startup
                {
                    let s = engine.settings();
                    let _ = engine.db.prune_logs(s.log_retention_days, s.log_max_rows);
                }

                let mut last_sec: i64 = Local::now().timestamp();
                let mut last_prune = Instant::now();

                while !engine.shutdown.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));

                    let now = Local::now();
                    let cur_sec = now.timestamp();
                    if cur_sec <= last_sec {
                        continue;
                    }

                    // Catch up at most 5 seconds if the OS briefly stalled; skip huge leaps (sleep/wake).
                    let start_sec = if cur_sec - last_sec > 5 {
                        cur_sec
                    } else {
                        last_sec + 1
                    };
                    last_sec = cur_sec;

                    let settings = engine.settings();
                    if !settings.scheduler_paused {
                        if let Ok(tasks) = engine.db.list_tasks() {
                            for sec in start_sec..=cur_sec {
                                if let Some(dt) = chrono::TimeZone::timestamp_opt(&Local, sec, 0).single() {
                                    // Normalize subsec=0
                                    let _ = dt.second();
                                    for task in &tasks {
                                        if should_fire_at_second(task, dt) {
                                            engine.spawn_task(task.clone(), TriggerKind::Auto);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if last_prune.elapsed() >= Duration::from_secs(6 * 3600) {
                        let _ = engine
                            .db
                            .prune_logs(settings.log_retention_days, settings.log_max_rows);
                        last_prune = Instant::now();
                    }
                }
            })
            .expect("failed to spawn scheduler thread");
    }

    fn spawn_task(&self, task: Task, trigger: TriggerKind) {
        // Overlap protection check
        {
            let map = self.running.lock().unwrap();
            if map.contains_key(&task.id) && (task.prevent_overlap || trigger == TriggerKind::Manual) {
                let msg = match trigger {
                    TriggerKind::Auto => "上一次执行尚未结束，防重叠机制已跳过本次自动触发",
                    TriggerKind::Manual => "任务正在运行中，已忽略重复手动触发",
                    TriggerKind::System => "任务正在运行中，已跳过",
                };
                let _ = self.db.insert_event_log(
                    task.id,
                    &task.name,
                    trigger,
                    RunStatus::Skipped,
                    msg,
                    "",
                );
                self.notify_changed();
                return;
            }
        }

        let cmd_preview = if task.args.trim().is_empty() {
            task.program.clone()
        } else {
            format!("{} {}", task.program, task.args)
        };
        let start_msg = format!(
            "{}触发 [{}] | {}",
            trigger.label(),
            task.launch_mode.short_label(),
            cmd_preview
        );

        let Ok(run_id) = self
            .db
            .insert_run_start(task.id, &task.name, trigger, &start_msg)
        else {
            return;
        };

        let active = ActiveRun {
            run_id,
            pid: Arc::new(Mutex::new(None)),
            cancel: Arc::new(AtomicBool::new(false)),
            started_at: now_ms(),
        };
        self.running.lock().unwrap().insert(task.id, active.clone());
        self.notify_changed();

        let engine = self.clone();
        std::thread::Builder::new()
            .name(format!("taskbell-run-{}", task.id))
            .spawn(move || {
                engine.execute_worker(task, trigger, run_id, active, cmd_preview);
            })
            .ok();
    }

    fn execute_worker(
        &self,
        task: Task,
        trigger: TriggerKind,
        run_id: i64,
        active: ActiveRun,
        cmd_preview: String,
    ) {
        let t0 = Instant::now();
        let working_dir = win_util::resolve_working_dir(&task.program, &task.working_dir);

        match task.launch_mode {
            LaunchMode::GuiApp => {
                let res = win_util::launch_gui_app(&task.program, &task.args, working_dir.as_deref());
                let dur = t0.elapsed().as_millis() as i64;
                match res {
                    Ok(pid_opt) => {
                        let pid_txt = pid_opt
                            .map(|p| format!("PID {p}"))
                            .unwrap_or_else(|| "Shell 启动".to_string());
                        let msg = format!(
                            "{}启动 GUI 应用成功 ({}, 耗时 {}) | {}",
                            trigger.label(),
                            pid_txt,
                            format_duration(dur),
                            cmd_preview
                        );
                        let _ = self.db.finish_run(
                            run_id,
                            task.id,
                            RunStatus::Success,
                            dur,
                            Some(0),
                            &msg,
                            "",
                        );
                    }
                    Err(e) => {
                        let msg = format!("{}启动 GUI 应用失败 | {}", trigger.label(), cmd_preview);
                        let _ = self.db.finish_run(
                            run_id,
                            task.id,
                            RunStatus::Failed,
                            dur,
                            None,
                            &msg,
                            &format!("{e:#}"),
                        );
                    }
                }
            }
            LaunchMode::Script => {
                self.run_script_mode(&task, trigger, run_id, &active, working_dir.as_deref(), &cmd_preview, t0);
            }
        }

        self.running.lock().unwrap().remove(&task.id);
        self.notify_changed();
    }

    #[allow(clippy::too_many_arguments)]
    fn run_script_mode(
        &self,
        task: &Task,
        trigger: TriggerKind,
        run_id: i64,
        active: &ActiveRun,
        working_dir: Option<&std::path::Path>,
        cmd_preview: &str,
        t0: Instant,
    ) {
        let (exe, args) = win_util::resolve_script_command(&task.program, &task.args);
        let mut cmd = Command::new(&exe);
        cmd.args(&args)
            .stdin(Stdio::null())
            // Intentionally discard stdout per design: only keep TaskBell execution logs + stderr
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        if let Some(dir) = working_dir {
            cmd.current_dir(dir);
        }
        #[cfg(target_os = "windows")]
        {
            cmd.creation_flags(win_util::CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let dur = t0.elapsed().as_millis() as i64;
                let msg = format!("{}启动失败 | {}", trigger.label(), cmd_preview);
                let _ = self.db.finish_run(
                    run_id,
                    task.id,
                    RunStatus::Failed,
                    dur,
                    None,
                    &msg,
                    &format!("无法启动进程 `{exe}`: {e}"),
                );
                return;
            }
        };

        let pid = child.id();
        *active.pid.lock().unwrap() = Some(pid);

        // Read stderr concurrently on a tiny reader thread with a hard 64KB cap
        let stderr_pipe = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let Some(mut pipe) = stderr_pipe else {
                return String::new();
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut truncated = false;
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if buf.len() < STDERR_CAP_BYTES {
                            let remain = STDERR_CAP_BYTES - buf.len();
                            let take = n.min(remain);
                            buf.extend_from_slice(&chunk[..take]);
                            if take < n {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                    Err(_) => break,
                }
            }
            let mut text = win_util::decode_windows_bytes(&buf);
            if truncated {
                text.push_str("\n... [stderr 超过 64KB，已自动截断]");
            }
            text.trim().to_string()
        });

        let timeout = task.timeout_secs.map(Duration::from_secs);
        let mut timed_out = false;
        let mut stopped = false;

        let exit_status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if active.cancel.load(Ordering::SeqCst) {
                        stopped = true;
                        win_util::kill_process_tree(pid);
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    if let Some(limit) = timeout {
                        if t0.elapsed() >= limit {
                            timed_out = true;
                            win_util::kill_process_tree(pid);
                            let _ = child.kill();
                            let _ = child.wait();
                            break None;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => break None,
            }
        };

        let stderr_text = stderr_handle.join().unwrap_or_default();
        let dur = t0.elapsed().as_millis() as i64;

        let (status, exit_code, msg) = if stopped {
            (
                RunStatus::Stopped,
                None,
                format!(
                    "{}任务被手动停止 (耗时 {}) | {}",
                    trigger.label(),
                    format_duration(dur),
                    cmd_preview
                ),
            )
        } else if timed_out {
            (
                RunStatus::Timeout,
                None,
                format!(
                    "{}任务超时强制终止 ({}s) | {}",
                    trigger.label(),
                    task.timeout_secs.unwrap_or(0),
                    cmd_preview
                ),
            )
        } else {
            let code = exit_status.and_then(|s| s.code());
            if code == Some(0) {
                (
                    RunStatus::Success,
                    code,
                    format!(
                        "{}执行成功 (退出码 0, 耗时 {}) | {}",
                        trigger.label(),
                        format_duration(dur),
                        cmd_preview
                    ),
                )
            } else {
                (
                    RunStatus::Failed,
                    code,
                    format!(
                        "{}执行失败 (退出码 {}, 耗时 {}) | {}",
                        trigger.label(),
                        code.map(|c| c.to_string()).unwrap_or_else(|| "未知".into()),
                        format_duration(dur),
                        cmd_preview
                    ),
                )
            }
        };

        let _ = self.db.finish_run(
            run_id,
            task.id,
            status,
            dur,
            exit_code,
            &msg,
            &stderr_text,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LogQuery, TaskInput};

    fn test_engine() -> TaskEngine {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "taskbell_runner_test_{}_{}_{}",
            std::process::id(),
            now_ms(),
            n
        ));
        let db = Database::open(&dir.join("test.db")).unwrap();
        TaskEngine::new(db, AppSettings::default())
    }

    #[test]
    fn script_discards_stdout_captures_stderr_and_exit_code() {
        let engine = test_engine();
        let mut input = TaskInput::default();
        input.name = "stderr测试".into();
        input.program = "cmd.exe".into();
        input.args = "/C echo NOISE_STDOUT & echo REAL_ERR 1>&2 & exit /B 7".into();
        let id = engine.db().create_task(&input).unwrap();

        engine.trigger_manual(id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while engine.is_running(id) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!engine.is_running(id));

        let logs = engine
            .db()
            .query_logs(&LogQuery {
                task_id: Some(id),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status, RunStatus::Failed);
        assert_eq!(logs[0].exit_code, Some(7));
        assert!(logs[0].stderr.contains("REAL_ERR"));
        assert!(!logs[0].stderr.contains("NOISE_STDOUT"));
        assert!(logs[0].message.contains("退出码 7"));

        let _ = std::fs::remove_dir_all(engine.db().path().parent().unwrap());
    }

    #[test]
    fn script_timeout_terminates_process() {
        let engine = test_engine();
        let mut input = TaskInput::default();
        input.name = "超时测试".into();
        input.program = "powershell.exe".into();
        input.args = "-NoProfile -Command Start-Sleep -Seconds 10".into();
        input.timeout_secs = Some(1);
        let id = engine.db().create_task(&input).unwrap();

        engine.trigger_manual(id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while engine.is_running(id) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!engine.is_running(id));

        let logs = engine
            .db()
            .query_logs(&LogQuery {
                task_id: Some(id),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status, RunStatus::Timeout);

        let _ = std::fs::remove_dir_all(engine.db().path().parent().unwrap());
    }
}
