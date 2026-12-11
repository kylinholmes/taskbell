use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchMode {
    Script,
    GuiApp,
}

impl LaunchMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Script => "script",
            Self::GuiApp => "gui_app",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "gui_app" => Self::GuiApp,
            _ => Self::Script,
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Script => "脚本",
            Self::GuiApp => "GUI",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    Daily,
    Workdays,
    Weekdays,
    Cron,
}

impl ScheduleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Workdays => "workdays",
            Self::Weekdays => "weekdays",
            Self::Cron => "cron",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "workdays" => Self::Workdays,
            "weekdays" => Self::Weekdays,
            "cron" => Self::Cron,
            _ => Self::Daily,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Success,
    Failed,
    Timeout,
    Stopped,
    Skipped,
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Stopped => "stopped",
            Self::Skipped => "skipped",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "success" => Self::Success,
            "failed" => Self::Failed,
            "timeout" => Self::Timeout,
            "stopped" => Self::Stopped,
            "skipped" => Self::Skipped,
            _ => Self::Failed,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::Success => "成功",
            Self::Failed => "失败",
            Self::Timeout => "超时",
            Self::Stopped => "已停止",
            Self::Skipped => "已跳过",
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Self::Failed | Self::Timeout)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Auto,
    Manual,
    System,
}

impl TriggerKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::System => "system",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "manual" => Self::Manual,
            "system" => Self::System,
            _ => Self::Auto,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Manual => "手动",
            Self::System => "系统",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub name: String,
    pub launch_mode: LaunchMode,
    pub program: String,
    pub args: String,
    pub working_dir: String,
    pub schedule_kind: ScheduleKind,
    /// Format: "HH:MM:SS"
    pub schedule_time: String,
    /// Bitmask: bit 0 = Mon .. bit 6 = Sun
    pub schedule_weekdays: u8,
    /// 6-field cron expression when schedule_kind == Cron
    pub cron_expr: String,
    /// Timeout in seconds (Script mode only; None = unlimited)
    pub timeout_secs: Option<u64>,
    /// Skip scheduled trigger if previous run is still active
    pub prevent_overlap: bool,
    /// Highlighted / audited key task
    pub marked: bool,
    /// Temporarily frozen (skipped by automatic scheduler)
    pub frozen: bool,
    pub remark: String,
    /// Epoch (ms) from which missed-run detection begins (updated on create / schedule change / unfreeze)
    pub schedule_epoch_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    // Cached summary from last actual execution (excluding Skipped)
    pub last_run_at: Option<i64>,
    pub last_status: Option<RunStatus>,
    pub last_duration_ms: Option<i64>,
    pub last_exit_code: Option<i32>,
}

/// Payload for creating or updating a task from the UI form
#[derive(Debug, Clone)]
pub struct TaskInput {
    pub name: String,
    pub launch_mode: LaunchMode,
    pub program: String,
    pub args: String,
    pub working_dir: String,
    pub schedule_kind: ScheduleKind,
    pub schedule_time: String,
    pub schedule_weekdays: u8,
    pub cron_expr: String,
    pub timeout_secs: Option<u64>,
    pub prevent_overlap: bool,
    pub marked: bool,
    pub frozen: bool,
    pub remark: String,
}

impl Default for TaskInput {
    fn default() -> Self {
        Self {
            name: String::new(),
            launch_mode: LaunchMode::Script,
            program: String::new(),
            args: String::new(),
            working_dir: String::new(),
            schedule_kind: ScheduleKind::Workdays,
            schedule_time: "09:00:00".to_string(),
            schedule_weekdays: 0b001_1111, // Mon-Fri
            cron_expr: "0 0 9 * * MON-FRI".to_string(),
            timeout_secs: Some(300),
            prevent_overlap: true,
            marked: false,
            frozen: false,
            remark: String::new(),
        }
    }
}

impl From<&Task> for TaskInput {
    fn from(t: &Task) -> Self {
        Self {
            name: t.name.clone(),
            launch_mode: t.launch_mode,
            program: t.program.clone(),
            args: t.args.clone(),
            working_dir: t.working_dir.clone(),
            schedule_kind: t.schedule_kind,
            schedule_time: t.schedule_time.clone(),
            schedule_weekdays: t.schedule_weekdays,
            cron_expr: t.cron_expr.clone(),
            timeout_secs: t.timeout_secs,
            prevent_overlap: t.prevent_overlap,
            marked: t.marked,
            frozen: t.frozen,
            remark: t.remark.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLog {
    pub id: i64,
    pub task_id: i64,
    pub task_name: String,
    pub trigger_kind: TriggerKind,
    pub status: RunStatus,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i32>,
    pub message: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub close_to_tray: bool,
    pub start_on_boot: bool,
    pub check_missed_runs: bool,
    pub log_retention_days: u32,
    pub log_max_rows: u32,
    pub dark_mode: bool,
    pub scheduler_paused: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            start_on_boot: false,
            check_missed_runs: true,
            log_retention_days: 30,
            log_max_rows: 5000,
            dark_mode: false,
            scheduler_paused: false,
        }
    }
}

/// Clean JSON export format (task definitions only, no runtime logs or IDs)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskExportBundle {
    pub version: u32,
    pub exported_at: String,
    pub tasks: Vec<TaskExportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskExportItem {
    pub name: String,
    pub launch_mode: LaunchMode,
    pub program: String,
    pub args: String,
    pub working_dir: String,
    pub schedule_kind: ScheduleKind,
    pub schedule_time: String,
    pub schedule_weekdays: u8,
    pub cron_expr: String,
    pub timeout_secs: Option<u64>,
    pub prevent_overlap: bool,
    pub marked: bool,
    pub frozen: bool,
    pub remark: String,
}

impl From<&Task> for TaskExportItem {
    fn from(t: &Task) -> Self {
        Self {
            name: t.name.clone(),
            launch_mode: t.launch_mode,
            program: t.program.clone(),
            args: t.args.clone(),
            working_dir: t.working_dir.clone(),
            schedule_kind: t.schedule_kind,
            schedule_time: t.schedule_time.clone(),
            schedule_weekdays: t.schedule_weekdays,
            cron_expr: t.cron_expr.clone(),
            timeout_secs: t.timeout_secs,
            prevent_overlap: t.prevent_overlap,
            marked: t.marked,
            frozen: t.frozen,
            remark: t.remark.clone(),
        }
    }
}

impl From<TaskExportItem> for TaskInput {
    fn from(item: TaskExportItem) -> Self {
        Self {
            name: item.name,
            launch_mode: item.launch_mode,
            program: item.program,
            args: item.args,
            working_dir: item.working_dir,
            schedule_kind: item.schedule_kind,
            schedule_time: item.schedule_time,
            schedule_weekdays: item.schedule_weekdays,
            cron_expr: item.cron_expr,
            timeout_secs: item.timeout_secs,
            prevent_overlap: item.prevent_overlap,
            marked: item.marked,
            frozen: item.frozen,
            remark: item.remark,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LogQuery {
    pub task_id: Option<i64>,
    pub keyword: String,
    pub filter: LogFilter,
    pub limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFilter {
    #[default]
    All,
    Failed,
    Auto,
    Manual,
}

pub fn now_ms() -> i64 {
    Local::now().timestamp_millis()
}

pub fn ts_to_local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

pub fn format_relative_ts(ms: i64, now: DateTime<Local>) -> String {
    let Some(dt) = ts_to_local(ms) else {
        return "-".to_string();
    };
    let today = now.date_naive();
    let d = dt.date_naive();
    if d == today {
        format!("今天 {}", dt.format("%H:%M:%S"))
    } else if d == today - chrono::Duration::days(1) {
        format!("昨天 {}", dt.format("%H:%M:%S"))
    } else if d == today + chrono::Duration::days(1) {
        format!("明天 {}", dt.format("%H:%M:%S"))
    } else {
        dt.format("%m-%d %H:%M:%S").to_string()
    }
}

pub fn format_full_ts(ms: i64) -> String {
    ts_to_local(ms)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "-".to_string())
}

pub fn format_duration(ms: i64) -> String {
    if ms < 0 {
        return "-".to_string();
    }
    if ms < 1000 {
        format!("{}ms", ms)
    } else if ms < 60_000 {
        format!("{:.2}s", ms as f64 / 1000.0)
    } else {
        let total_s = ms / 1000;
        let m = total_s / 60;
        let s = total_s % 60;
        if m < 60 {
            format!("{}m{:02}s", m, s)
        } else {
            let h = m / 60;
            let rm = m % 60;
            format!("{}h{:02}m", h, rm)
        }
    }
}

pub fn format_countdown(secs: i64) -> String {
    if secs <= 0 {
        "即将触发".to_string()
    } else if secs < 60 {
        format!("{}秒后", secs)
    } else if secs < 3600 {
        let m = secs / 60;
        let s = secs % 60;
        format!("{}分{}秒后", m, s)
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        format!("{}小时{}分后", h, m)
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        format!("{}天{}小时后", d, h)
    }
}
