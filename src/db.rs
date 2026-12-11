use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{
    AppSettings, LaunchMode, LogFilter, LogQuery, RunLog, RunStatus, ScheduleKind, Task,
    TaskExportBundle, TaskExportItem, TaskInput, TriggerKind, now_ms,
};

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl Database {
    pub fn open_default() -> Result<Self> {
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("TaskBell");
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("创建数据目录失败: {}", data_dir.display()))?;
        let db_path = data_dir.join("taskbell.db");
        Self::open(&db_path)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("打开 SQLite 数据库失败: {}", path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            ",
        )?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            path: path.to_path_buf(),
        };
        db.init_schema()?;
        db.recover_stale_running()?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS tasks (
                id                INTEGER PRIMARY KEY AUTOINCREMENT,
                name              TEXT NOT NULL,
                launch_mode       TEXT NOT NULL DEFAULT 'script',
                program           TEXT NOT NULL,
                args              TEXT NOT NULL DEFAULT '',
                working_dir       TEXT NOT NULL DEFAULT '',
                schedule_kind     TEXT NOT NULL DEFAULT 'workdays',
                schedule_time     TEXT NOT NULL DEFAULT '09:00:00',
                schedule_weekdays INTEGER NOT NULL DEFAULT 31,
                cron_expr         TEXT NOT NULL DEFAULT '',
                timeout_secs      INTEGER,
                prevent_overlap   INTEGER NOT NULL DEFAULT 1,
                marked            INTEGER NOT NULL DEFAULT 0,
                frozen            INTEGER NOT NULL DEFAULT 0,
                remark            TEXT NOT NULL DEFAULT '',
                schedule_epoch_at INTEGER NOT NULL,
                created_at        INTEGER NOT NULL,
                updated_at        INTEGER NOT NULL,
                last_run_at       INTEGER,
                last_status       TEXT,
                last_duration_ms  INTEGER,
                last_exit_code    INTEGER
            );

            CREATE TABLE IF NOT EXISTS run_logs (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id      INTEGER NOT NULL,
                task_name    TEXT NOT NULL,
                trigger_kind TEXT NOT NULL,
                status       TEXT NOT NULL,
                started_at   INTEGER NOT NULL,
                finished_at  INTEGER,
                duration_ms  INTEGER,
                exit_code    INTEGER,
                message      TEXT NOT NULL DEFAULT '',
                stderr       TEXT NOT NULL DEFAULT ''
            );

            CREATE INDEX IF NOT EXISTS idx_run_logs_task_started
                ON run_logs (task_id, started_at DESC);
            CREATE INDEX IF NOT EXISTS idx_run_logs_started
                ON run_logs (started_at DESC);

            CREATE TABLE IF NOT EXISTS settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;
        Ok(())
    }

    /// Any run still marked 'running' from a prior crash is cleanly closed out on startup.
    fn recover_stale_running(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        conn.execute(
            "UPDATE run_logs
             SET status = 'stopped',
                 finished_at = ?1,
                 message = CASE
                     WHEN message = '' THEN '上次运行因应用退出而中断'
                     ELSE message || ' (因应用退出而中断)'
                 END
             WHERE status = 'running'",
            params![now],
        )?;
        conn.execute(
            "UPDATE tasks
             SET last_status = 'stopped'
             WHERE last_status = 'running'",
            [],
        )?;
        Ok(())
    }

    pub fn list_tasks(&self) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, launch_mode, program, args, working_dir,
                    schedule_kind, schedule_time, schedule_weekdays, cron_expr,
                    timeout_secs, prevent_overlap, marked, frozen, remark,
                    schedule_epoch_at, created_at, updated_at,
                    last_run_at, last_status, last_duration_ms, last_exit_code
             FROM tasks
             ORDER BY schedule_time ASC, id ASC",
        )?;
        let rows = stmt.query_map([], map_task_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn get_task(&self, id: i64) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, launch_mode, program, args, working_dir,
                    schedule_kind, schedule_time, schedule_weekdays, cron_expr,
                    timeout_secs, prevent_overlap, marked, frozen, remark,
                    schedule_epoch_at, created_at, updated_at,
                    last_run_at, last_status, last_duration_ms, last_exit_code
             FROM tasks WHERE id = ?1",
            params![id],
            map_task_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn create_task(&self, input: &TaskInput) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO tasks (
                name, launch_mode, program, args, working_dir,
                schedule_kind, schedule_time, schedule_weekdays, cron_expr,
                timeout_secs, prevent_overlap, marked, frozen, remark,
                schedule_epoch_at, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17
             )",
            params![
                input.name.trim(),
                input.launch_mode.as_str(),
                input.program.trim(),
                input.args.trim(),
                input.working_dir.trim(),
                input.schedule_kind.as_str(),
                input.schedule_time.trim(),
                input.schedule_weekdays as i64,
                input.cron_expr.trim(),
                input.timeout_secs.map(|v| v as i64),
                if input.prevent_overlap { 1 } else { 0 },
                if input.marked { 1 } else { 0 },
                if input.frozen { 1 } else { 0 },
                input.remark.trim(),
                now,
                now,
                now,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn update_task(&self, id: i64, input: &TaskInput) -> Result<()> {
        let existing = self
            .get_task(id)?
            .with_context(|| format!("任务不存在: id={id}"))?;
        let now = now_ms();
        let schedule_changed = existing.schedule_kind != input.schedule_kind
            || existing.schedule_time != input.schedule_time.trim()
            || existing.schedule_weekdays != input.schedule_weekdays
            || existing.cron_expr != input.cron_expr.trim()
            || (existing.frozen && !input.frozen);
        let new_epoch = if schedule_changed {
            now
        } else {
            existing.schedule_epoch_at
        };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET
                name = ?1,
                launch_mode = ?2,
                program = ?3,
                args = ?4,
                working_dir = ?5,
                schedule_kind = ?6,
                schedule_time = ?7,
                schedule_weekdays = ?8,
                cron_expr = ?9,
                timeout_secs = ?10,
                prevent_overlap = ?11,
                marked = ?12,
                frozen = ?13,
                remark = ?14,
                schedule_epoch_at = ?15,
                updated_at = ?16
             WHERE id = ?17",
            params![
                input.name.trim(),
                input.launch_mode.as_str(),
                input.program.trim(),
                input.args.trim(),
                input.working_dir.trim(),
                input.schedule_kind.as_str(),
                input.schedule_time.trim(),
                input.schedule_weekdays as i64,
                input.cron_expr.trim(),
                input.timeout_secs.map(|v| v as i64),
                if input.prevent_overlap { 1 } else { 0 },
                if input.marked { 1 } else { 0 },
                if input.frozen { 1 } else { 0 },
                input.remark.trim(),
                new_epoch,
                now,
                id,
            ],
        )?;
        Ok(())
    }

    pub fn delete_task(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn set_task_marked(&self, id: i64, marked: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET marked = ?1, updated_at = ?2 WHERE id = ?3",
            params![if marked { 1 } else { 0 }, now_ms(), id],
        )?;
        Ok(())
    }

    pub fn set_task_frozen(&self, id: i64, frozen: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        if frozen {
            conn.execute(
                "UPDATE tasks SET frozen = 1, updated_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
        } else {
            // Reset schedule_epoch_at on unfreeze so paused period is never flagged as missed
            conn.execute(
                "UPDATE tasks SET frozen = 0, schedule_epoch_at = ?1, updated_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
        }
        Ok(())
    }

    pub fn set_tasks_frozen_batch(&self, ids: &[i64], frozen: bool) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let now = now_ms();
        let mut affected = 0;
        for &id in ids {
            let n = if frozen {
                tx.execute(
                    "UPDATE tasks SET frozen = 1, updated_at = ?1 WHERE id = ?2",
                    params![now, id],
                )?
            } else {
                tx.execute(
                    "UPDATE tasks SET frozen = 0, schedule_epoch_at = ?1, updated_at = ?1 WHERE id = ?2",
                    params![now, id],
                )?
            };
            affected += n;
        }
        tx.commit()?;
        Ok(affected)
    }

    pub fn set_all_frozen(&self, frozen: bool) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        let n = if frozen {
            conn.execute("UPDATE tasks SET frozen = 1, updated_at = ?1 WHERE frozen = 0", params![now])?
        } else {
            conn.execute(
                "UPDATE tasks SET frozen = 0, schedule_epoch_at = ?1, updated_at = ?1 WHERE frozen = 1",
                params![now],
            )?
        };
        Ok(n)
    }

    pub fn insert_run_start(
        &self,
        task_id: i64,
        task_name: &str,
        trigger: TriggerKind,
        message: &str,
    ) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO run_logs (task_id, task_name, trigger_kind, status, started_at, message, stderr)
             VALUES (?1, ?2, ?3, 'running', ?4, ?5, '')",
            params![task_id, task_name, trigger.as_str(), now, message],
        )?;
        let run_id = conn.last_insert_rowid();
        conn.execute(
            "UPDATE tasks
             SET last_run_at = ?1,
                 last_status = 'running',
                 last_duration_ms = NULL,
                 last_exit_code = NULL
             WHERE id = ?2",
            params![now, task_id],
        )?;
        Ok(run_id)
    }

    pub fn finish_run(
        &self,
        run_id: i64,
        task_id: i64,
        status: RunStatus,
        duration_ms: i64,
        exit_code: Option<i32>,
        message: &str,
        stderr: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        conn.execute(
            "UPDATE run_logs
             SET status = ?1,
                 finished_at = ?2,
                 duration_ms = ?3,
                 exit_code = ?4,
                 message = ?5,
                 stderr = ?6
             WHERE id = ?7",
            params![
                status.as_str(),
                now,
                duration_ms,
                exit_code,
                message,
                stderr,
                run_id,
            ],
        )?;
        conn.execute(
            "UPDATE tasks
             SET last_status = ?1,
                 last_duration_ms = ?2,
                 last_exit_code = ?3
             WHERE id = ?4",
            params![status.as_str(), duration_ms, exit_code, task_id],
        )?;
        Ok(())
    }

    pub fn insert_event_log(
        &self,
        task_id: i64,
        task_name: &str,
        trigger: TriggerKind,
        status: RunStatus,
        message: &str,
        stderr: &str,
    ) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO run_logs (
                task_id, task_name, trigger_kind, status,
                started_at, finished_at, duration_ms, message, stderr
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?5, 0, ?6, ?7)",
            params![
                task_id,
                task_name,
                trigger.as_str(),
                status.as_str(),
                now,
                message,
                stderr,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn query_logs(&self, q: &LogQuery) -> Result<Vec<RunLog>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, task_id, task_name, trigger_kind, status,
                    started_at, finished_at, duration_ms, exit_code, message, stderr
             FROM run_logs
             WHERE 1 = 1",
        );
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(tid) = q.task_id {
            sql.push_str(" AND task_id = ?");
            values.push(tid.into());
        }
        match q.filter {
            LogFilter::All => {}
            LogFilter::Failed => {
                sql.push_str(" AND status IN ('failed', 'timeout')");
            }
            LogFilter::Auto => {
                sql.push_str(" AND trigger_kind = 'auto'");
            }
            LogFilter::Manual => {
                sql.push_str(" AND trigger_kind = 'manual'");
            }
        }
        let kw = q.keyword.trim();
        if !kw.is_empty() {
            let pattern = format!("%{}%", kw.to_lowercase());
            sql.push_str(
                " AND (LOWER(task_name) LIKE ? OR LOWER(message) LIKE ? OR LOWER(stderr) LIKE ?)",
            );
            values.push(pattern.clone().into());
            values.push(pattern.clone().into());
            values.push(pattern.into());
        }

        let limit = if q.limit == 0 { 200 } else { q.limit };
        sql.push_str(" ORDER BY started_at DESC, id DESC LIMIT ?");
        values.push((limit as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok(RunLog {
                id: row.get(0)?,
                task_id: row.get(1)?,
                task_name: row.get(2)?,
                trigger_kind: TriggerKind::from_db(&row.get::<_, String>(3)?),
                status: RunStatus::from_db(&row.get::<_, String>(4)?),
                started_at: row.get(5)?,
                finished_at: row.get(6)?,
                duration_ms: row.get(7)?,
                exit_code: row.get(8)?,
                message: row.get(9)?,
                stderr: row.get(10)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn clear_logs(&self, task_id: Option<i64>) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n = match task_id {
            Some(tid) => conn.execute(
                "DELETE FROM run_logs WHERE task_id = ?1 AND status != 'running'",
                params![tid],
            )?,
            None => conn.execute("DELETE FROM run_logs WHERE status != 'running'", [])?,
        };
        Ok(n)
    }

    pub fn prune_logs(&self, retention_days: u32, max_rows: u32) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let mut deleted = 0;
        if retention_days > 0 {
            let cutoff = now_ms() - (retention_days as i64) * 86_400_000;
            deleted += conn.execute(
                "DELETE FROM run_logs WHERE started_at < ?1 AND status != 'running'",
                params![cutoff],
            )?;
        }
        if max_rows > 0 {
            deleted += conn.execute(
                "DELETE FROM run_logs
                 WHERE status != 'running'
                   AND id NOT IN (
                       SELECT id FROM run_logs ORDER BY started_at DESC, id DESC LIMIT ?1
                   )",
                params![max_rows as i64],
            )?;
        }
        Ok(deleted)
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let conn = self.conn.lock().unwrap();
        let mut settings = AppSettings::default();
        let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (k, v) = row?;
            match k.as_str() {
                "close_to_tray" => settings.close_to_tray = v == "1" || v == "true",
                "start_on_boot" => settings.start_on_boot = v == "1" || v == "true",
                "check_missed_runs" => settings.check_missed_runs = v == "1" || v == "true",
                "log_retention_days" => {
                    if let Ok(n) = v.parse() {
                        settings.log_retention_days = n;
                    }
                }
                "log_max_rows" => {
                    if let Ok(n) = v.parse() {
                        settings.log_max_rows = n;
                    }
                }
                "dark_mode" => settings.dark_mode = v == "1" || v == "true",
                "scheduler_paused" => settings.scheduler_paused = v == "1" || v == "true",
                _ => {}
            }
        }
        Ok(settings)
    }

    pub fn save_settings(&self, s: &AppSettings) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let pairs = [
            ("close_to_tray", if s.close_to_tray { "1" } else { "0" }.to_string()),
            ("start_on_boot", if s.start_on_boot { "1" } else { "0" }.to_string()),
            ("check_missed_runs", if s.check_missed_runs { "1" } else { "0" }.to_string()),
            ("log_retention_days", s.log_retention_days.to_string()),
            ("log_max_rows", s.log_max_rows.to_string()),
            ("dark_mode", if s.dark_mode { "1" } else { "0" }.to_string()),
            ("scheduler_paused", if s.scheduler_paused { "1" } else { "0" }.to_string()),
        ];
        for (k, v) in pairs {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn export_tasks_json(&self) -> Result<String> {
        let tasks = self.list_tasks()?;
        let bundle = TaskExportBundle {
            version: 1,
            exported_at: chrono::Local::now().to_rfc3339(),
            tasks: tasks.iter().map(TaskExportItem::from).collect(),
        };
        serde_json::to_string_pretty(&bundle).map_err(Into::into)
    }

    pub fn import_tasks_json(&self, raw_json: &str) -> Result<usize> {
        let items: Vec<TaskExportItem> =
            if let Ok(bundle) = serde_json::from_str::<TaskExportBundle>(raw_json) {
                bundle.tasks
            } else {
                serde_json::from_str::<Vec<TaskExportItem>>(raw_json)
                    .context("JSON 格式无效，请检查是否为 TaskBell 导出的配置文件")?
            };
        let mut count = 0;
        for item in items {
            if item.name.trim().is_empty() || item.program.trim().is_empty() {
                continue;
            }
            let input = TaskInput::from(item);
            self.create_task(&input)?;
            count += 1;
        }
        Ok(count)
    }
}

fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let last_status_str: Option<String> = row.get(19)?;
    let timeout_i64: Option<i64> = row.get(10)?;
    Ok(Task {
        id: row.get(0)?,
        name: row.get(1)?,
        launch_mode: LaunchMode::from_db(&row.get::<_, String>(2)?),
        program: row.get(3)?,
        args: row.get(4)?,
        working_dir: row.get(5)?,
        schedule_kind: ScheduleKind::from_db(&row.get::<_, String>(6)?),
        schedule_time: row.get(7)?,
        schedule_weekdays: row.get::<_, i64>(8)? as u8,
        cron_expr: row.get(9)?,
        timeout_secs: timeout_i64.and_then(|v| if v > 0 { Some(v as u64) } else { None }),
        prevent_overlap: row.get::<_, i64>(11)? != 0,
        marked: row.get::<_, i64>(12)? != 0,
        frozen: row.get::<_, i64>(13)? != 0,
        remark: row.get(14)?,
        schedule_epoch_at: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
        last_run_at: row.get(18)?,
        last_status: last_status_str.as_deref().map(RunStatus::from_db),
        last_duration_ms: row.get(20)?,
        last_exit_code: row.get(21)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> Database {
        let dir = std::env::temp_dir().join(format!(
            "taskbell_test_{}_{}",
            std::process::id(),
            now_ms()
        ));
        let path = dir.join("test.db");
        Database::open(&path).unwrap()
    }

    #[test]
    fn crud_logs_and_export_import() {
        let db = temp_db();
        let mut input = TaskInput::default();
        input.name = "每日清理".into();
        input.program = "C:\\scripts\\clean.py".into();
        input.marked = true;

        let id = db.create_task(&input).unwrap();
        let tasks = db.list_tasks().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "每日清理");
        assert!(tasks[0].marked);

        let run_id = db
            .insert_run_start(id, "每日清理", TriggerKind::Manual, "手动触发")
            .unwrap();
        db.finish_run(
            run_id,
            id,
            RunStatus::Failed,
            1250,
            Some(1),
            "执行失败 (退出码 1)",
            "PermissionError: denied",
        )
        .unwrap();

        let logs = db
            .query_logs(&LogQuery {
                task_id: Some(id),
                keyword: "permission".into(),
                filter: LogFilter::Failed,
                limit: 50,
            })
            .unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].exit_code, Some(1));

        let json = db.export_tasks_json().unwrap();
        let imported = db.import_tasks_json(&json).unwrap();
        assert_eq!(imported, 1);
        assert_eq!(db.list_tasks().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(db.path().parent().unwrap());
    }
}
