use std::str::FromStr;

use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Duration, Local, TimeZone, Weekday};
use cron::Schedule;

use crate::model::{RunStatus, ScheduleKind, Task, TaskInput};

pub const MASK_MON: u8 = 1 << 0;
pub const MASK_TUE: u8 = 1 << 1;
pub const MASK_WED: u8 = 1 << 2;
pub const MASK_THU: u8 = 1 << 3;
pub const MASK_FRI: u8 = 1 << 4;
pub const MASK_SAT: u8 = 1 << 5;
pub const MASK_SUN: u8 = 1 << 6;
pub const MASK_WORKDAYS: u8 = MASK_MON | MASK_TUE | MASK_WED | MASK_THU | MASK_FRI;
pub const MASK_ALL: u8 = 0x7F;

pub fn weekday_bit(wd: Weekday) -> u8 {
    match wd {
        Weekday::Mon => MASK_MON,
        Weekday::Tue => MASK_TUE,
        Weekday::Wed => MASK_WED,
        Weekday::Thu => MASK_THU,
        Weekday::Fri => MASK_FRI,
        Weekday::Sat => MASK_SAT,
        Weekday::Sun => MASK_SUN,
    }
}

pub fn parse_hms(s: &str) -> Result<(u32, u32, u32)> {
    let trimmed = s.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        bail!("时间格式应为 HH:MM:SS（例如 09:05:30）");
    }
    let h: u32 = parts[0]
        .parse()
        .map_err(|_| anyhow::anyhow!("小时格式无效"))?;
    let m: u32 = parts[1]
        .parse()
        .map_err(|_| anyhow::anyhow!("分钟格式无效"))?;
    let sec: u32 = if parts.len() == 3 {
        parts[2]
            .parse()
            .map_err(|_| anyhow::anyhow!("秒格式无效"))?
    } else {
        0
    };
    if h > 23 || m > 59 || sec > 59 {
        bail!("时间超出范围（00:00:00 ~ 23:59:59）");
    }
    Ok((h, m, sec))
}

pub fn normalize_hms(s: &str) -> Result<String> {
    let (h, m, sec) = parse_hms(s)?;
    Ok(format!("{:02}:{:02}:{:02}", h, m, sec))
}

pub fn validate_cron(expr: &str) -> Result<Schedule> {
    let trimmed = expr.trim();
    let field_count = trimmed.split_whitespace().count();
    if field_count != 6 && field_count != 7 {
        bail!("请填写 6 位 Cron 表达式（秒 分 时 日 月 周），例如: 0 30 9 * * MON-FRI");
    }
    Schedule::from_str(trimmed).map_err(|e| anyhow::anyhow!("Cron 表达式语法有误: {e}"))
}

pub fn validate_task_input(input: &TaskInput) -> Result<()> {
    if input.name.trim().is_empty() {
        bail!("任务名称不能为空");
    }
    if input.program.trim().is_empty() {
        bail!("程序或脚本路径不能为空");
    }
    match input.schedule_kind {
        ScheduleKind::Daily | ScheduleKind::Workdays => {
            parse_hms(&input.schedule_time)?;
        }
        ScheduleKind::Weekdays => {
            parse_hms(&input.schedule_time)?;
            if input.schedule_weekdays & MASK_ALL == 0 {
                bail!("请至少选择一个执行星期");
            }
        }
        ScheduleKind::Cron => {
            validate_cron(&input.cron_expr)?;
        }
    }
    Ok(())
}

fn mask_for_task(kind: ScheduleKind, weekdays: u8) -> u8 {
    match kind {
        ScheduleKind::Daily => MASK_ALL,
        ScheduleKind::Workdays => MASK_WORKDAYS,
        ScheduleKind::Weekdays => weekdays & MASK_ALL,
        ScheduleKind::Cron => 0,
    }
}

pub fn next_run_after_spec(
    kind: ScheduleKind,
    schedule_time: &str,
    schedule_weekdays: u8,
    cron_expr: &str,
    after: DateTime<Local>,
) -> Option<DateTime<Local>> {
    match kind {
        ScheduleKind::Cron => {
            let sched = validate_cron(cron_expr).ok()?;
            sched.after(&after).next()
        }
        ScheduleKind::Daily | ScheduleKind::Workdays | ScheduleKind::Weekdays => {
            let (h, m, s) = parse_hms(schedule_time).ok()?;
            let mask = mask_for_task(kind, schedule_weekdays);
            if mask == 0 {
                return None;
            }
            let base_date = after.date_naive();
            for offset in 0..=8 {
                let d = base_date + Duration::days(offset);
                if (mask & weekday_bit(d.weekday())) == 0 {
                    continue;
                }
                if let Some(naive_dt) = d.and_hms_opt(h, m, s) {
                    if let Some(local_dt) = Local.from_local_datetime(&naive_dt).earliest() {
                        if local_dt > after {
                            return Some(local_dt);
                        }
                    }
                }
            }
            None
        }
    }
}

pub fn prev_run_before_spec(
    kind: ScheduleKind,
    schedule_time: &str,
    schedule_weekdays: u8,
    cron_expr: &str,
    before: DateTime<Local>,
) -> Option<DateTime<Local>> {
    match kind {
        ScheduleKind::Cron => {
            let sched = validate_cron(cron_expr).ok()?;
            // cron's next_back returns strictly before `before`, so step +1s to allow inclusive match
            let probe = before + Duration::seconds(1);
            sched.after(&probe).next_back()
        }
        ScheduleKind::Daily | ScheduleKind::Workdays | ScheduleKind::Weekdays => {
            let (h, m, s) = parse_hms(schedule_time).ok()?;
            let mask = mask_for_task(kind, schedule_weekdays);
            if mask == 0 {
                return None;
            }
            let base_date = before.date_naive();
            for offset in 0..=8 {
                let d = base_date - Duration::days(offset);
                if (mask & weekday_bit(d.weekday())) == 0 {
                    continue;
                }
                if let Some(naive_dt) = d.and_hms_opt(h, m, s) {
                    if let Some(local_dt) = Local.from_local_datetime(&naive_dt).earliest() {
                        if local_dt <= before {
                            return Some(local_dt);
                        }
                    }
                }
            }
            None
        }
    }
}

pub fn next_run_after(task: &Task, after: DateTime<Local>) -> Option<DateTime<Local>> {
    next_run_after_spec(
        task.schedule_kind,
        &task.schedule_time,
        task.schedule_weekdays,
        &task.cron_expr,
        after,
    )
}

pub fn prev_run_before(task: &Task, before: DateTime<Local>) -> Option<DateTime<Local>> {
    prev_run_before_spec(
        task.schedule_kind,
        &task.schedule_time,
        task.schedule_weekdays,
        &task.cron_expr,
        before,
    )
}

pub fn should_fire_at_second(task: &Task, dt: DateTime<Local>) -> bool {
    if task.frozen {
        return false;
    }
    let dt_sec = dt
        .date_naive()
        .and_hms_opt(
            chrono::Timelike::hour(&dt),
            chrono::Timelike::minute(&dt),
            chrono::Timelike::second(&dt),
        )
        .and_then(|ndt| Local.from_local_datetime(&ndt).earliest());
    let Some(dt_sec) = dt_sec else {
        return false;
    };

    match task.schedule_kind {
        ScheduleKind::Cron => {
            let Ok(sched) = validate_cron(&task.cron_expr) else {
                return false;
            };
            sched.includes(dt_sec)
        }
        ScheduleKind::Daily | ScheduleKind::Workdays | ScheduleKind::Weekdays => {
            let Ok((h, m, s)) = parse_hms(&task.schedule_time) else {
                return false;
            };
            let mask = mask_for_task(task.schedule_kind, task.schedule_weekdays);
            (mask & weekday_bit(dt_sec.weekday())) != 0
                && chrono::Timelike::hour(&dt_sec) == h
                && chrono::Timelike::minute(&dt_sec) == m
                && chrono::Timelike::second(&dt_sec) == s
        }
    }
}

pub fn format_schedule_summary(task: &Task) -> String {
    match task.schedule_kind {
        ScheduleKind::Daily => format!("每天 {}", task.schedule_time),
        ScheduleKind::Workdays => format!("工作日 {}", task.schedule_time),
        ScheduleKind::Weekdays => {
            let labels = [
                (MASK_MON, "一"),
                (MASK_TUE, "二"),
                (MASK_WED, "三"),
                (MASK_THU, "四"),
                (MASK_FRI, "五"),
                (MASK_SAT, "六"),
                (MASK_SUN, "日"),
            ];
            let chosen: Vec<&str> = labels
                .iter()
                .filter(|(bit, _)| (task.schedule_weekdays & bit) != 0)
                .map(|(_, l)| *l)
                .collect();
            if chosen.is_empty() {
                format!("未选星期 {}", task.schedule_time)
            } else {
                format!("周{} {}", chosen.join("/"), task.schedule_time)
            }
        }
        ScheduleKind::Cron => task.cron_expr.clone(),
    }
}

pub fn format_weekday_cn(wd: Weekday) -> &'static str {
    match wd {
        Weekday::Mon => "周一",
        Weekday::Tue => "周二",
        Weekday::Wed => "周三",
        Weekday::Thu => "周四",
        Weekday::Fri => "周五",
        Weekday::Sat => "周六",
        Weekday::Sun => "周日",
    }
}

pub fn preview_next_run_text(
    kind: ScheduleKind,
    schedule_time: &str,
    schedule_weekdays: u8,
    cron_expr: &str,
) -> Result<String> {
    match kind {
        ScheduleKind::Daily | ScheduleKind::Workdays => {
            parse_hms(schedule_time)?;
        }
        ScheduleKind::Weekdays => {
            parse_hms(schedule_time)?;
            if schedule_weekdays & MASK_ALL == 0 {
                bail!("请至少选择一个星期");
            }
        }
        ScheduleKind::Cron => {
            validate_cron(cron_expr)?;
        }
    }
    let now = Local::now();
    match next_run_after_spec(kind, schedule_time, schedule_weekdays, cron_expr, now) {
        Some(next) => Ok(format!(
            "{} ({})",
            next.format("%Y-%m-%d %H:%M:%S"),
            format_weekday_cn(next.weekday())
        )),
        None => Ok("无匹配的未来触发时间".to_string()),
    }
}

/// Zero-dependency missed-run detection:
/// An unfrozen task is missed if its most recent scheduled time (with 15s grace)
/// occurred AFTER `schedule_epoch_at`, yet `last_run_at` is older (or None).
pub fn is_task_missed(task: &Task, now: DateTime<Local>) -> bool {
    if task.frozen || task.last_status == Some(RunStatus::Running) {
        return false;
    }
    let probe = now - Duration::seconds(15);
    let Some(last_sched) = prev_run_before(task, probe) else {
        return false;
    };
    let last_sched_ms = last_sched.timestamp_millis();
    if last_sched_ms <= task.schedule_epoch_at {
        return false;
    }
    match task.last_run_at {
        Some(last_run) => last_run < last_sched_ms - 5_000,
        None => true,
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuditSummary {
    pub marked_total: usize,
    pub failed_tasks: Vec<(i64, String)>,
    pub missed_tasks: Vec<(i64, String)>,
}

impl AuditSummary {
    pub fn has_issues(&self) -> bool {
        !self.failed_tasks.is_empty() || !self.missed_tasks.is_empty()
    }

    pub fn first_issue_task_id(&self) -> Option<i64> {
        self.failed_tasks
            .first()
            .or_else(|| self.missed_tasks.first())
            .map(|(id, _)| *id)
    }
}

pub fn compute_audit_summary(
    tasks: &[Task],
    check_missed: bool,
    now: DateTime<Local>,
) -> AuditSummary {
    let mut summary = AuditSummary::default();
    for t in tasks {
        if !t.marked {
            continue;
        }
        summary.marked_total += 1;
        let failed = t.last_status.map(|s| s.is_error()).unwrap_or(false);
        if failed {
            summary.failed_tasks.push((t.id, t.name.clone()));
        } else if check_missed && is_task_missed(t, now) {
            summary.missed_tasks.push((t.id, t.name.clone()));
        }
    }
    summary
}

pub fn next_upcoming_task(tasks: &[Task], now: DateTime<Local>) -> Option<(i64, String, DateTime<Local>)> {
    let mut best: Option<(i64, String, DateTime<Local>)> = None;
    for t in tasks {
        if t.frozen {
            continue;
        }
        if let Some(dt) = next_run_after(t, now) {
            let replace = match &best {
                None => true,
                Some((_, _, cur)) => dt < *cur,
            };
            if replace {
                best = Some((t.id, t.name.clone(), dt));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LaunchMode;

    fn sample_task(kind: ScheduleKind, time: &str, weekdays: u8, cron_expr: &str) -> Task {
        let now = Local::now().timestamp_millis();
        Task {
            id: 1,
            name: "test".into(),
            launch_mode: LaunchMode::Script,
            program: "cmd.exe".into(),
            args: String::new(),
            working_dir: String::new(),
            schedule_kind: kind,
            schedule_time: time.into(),
            schedule_weekdays: weekdays,
            cron_expr: cron_expr.into(),
            timeout_secs: None,
            prevent_overlap: true,
            marked: true,
            frozen: false,
            remark: String::new(),
            schedule_epoch_at: now - 86_400_000 * 3,
            created_at: now - 86_400_000 * 3,
            updated_at: now - 86_400_000 * 3,
            last_run_at: None,
            last_status: None,
            last_duration_ms: None,
            last_exit_code: None,
        }
    }

    #[test]
    fn daily_next_and_prev() {
        let t = sample_task(ScheduleKind::Daily, "09:05:30", MASK_ALL, "");
        let probe = Local.with_ymd_and_hms(2026, 12, 11, 9, 0, 0).unwrap();
        let next = next_run_after(&t, probe).unwrap();
        assert_eq!(next.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-12-11 09:05:30");

        let prev = prev_run_before(&t, probe).unwrap();
        assert_eq!(prev.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-12-10 09:05:30");
    }

    #[test]
    fn cron_next_and_prev() {
        let t = sample_task(ScheduleKind::Cron, "", 0, "0 */15 * * * *");
        let probe = Local.with_ymd_and_hms(2026, 12, 11, 10, 7, 0).unwrap();
        let next = next_run_after(&t, probe).unwrap();
        assert_eq!(next.format("%H:%M:%S").to_string(), "10:15:00");

        let prev = prev_run_before(&t, probe).unwrap();
        assert_eq!(prev.format("%H:%M:%S").to_string(), "10:00:00");
    }

    #[test]
    fn missed_run_respects_epoch_and_freeze() {
        let now = Local.with_ymd_and_hms(2026, 12, 11, 10, 0, 0).unwrap();
        let mut t = sample_task(ScheduleKind::Daily, "09:00:00", MASK_ALL, "");
        t.schedule_epoch_at = Local.with_ymd_and_hms(2026, 12, 10, 8, 0, 0).unwrap().timestamp_millis();
        t.last_run_at = Some(Local.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap().timestamp_millis());
        assert!(is_task_missed(&t, now));

        // Newly created after 09:00 should NOT be flagged missed
        t.schedule_epoch_at = Local.with_ymd_and_hms(2026, 12, 11, 9, 30, 0).unwrap().timestamp_millis();
        assert!(!is_task_missed(&t, now));

        // Frozen task should never be flagged missed
        t.schedule_epoch_at = Local.with_ymd_and_hms(2026, 12, 10, 8, 0, 0).unwrap().timestamp_millis();
        t.frozen = true;
        assert!(!is_task_missed(&t, now));
    }
}
