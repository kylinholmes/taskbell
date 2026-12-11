use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Local;
use gpui_kit::component::button::*;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{ResizableState, resizable_panel, v_resizable};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tray_icon::menu::{MenuEvent, MenuId, MenuItem};
use tray_icon::{
    MouseButton as TrayMouseButton, MouseButtonState as TrayMouseButtonState, TrayIconEvent,
};

use crate::model::{
    AppSettings, LaunchMode, LogFilter, LogQuery, RunLog, RunStatus, Task, TaskInput,
    format_countdown, format_duration, format_full_ts, format_relative_ts,
};
use crate::runner::TaskEngine;
use crate::schedule::{
    AuditSummary, compute_audit_summary, format_schedule_summary, is_task_missed,
    next_upcoming_task,
};
use crate::ui::icons;
use crate::ui::settings_dialog::SettingsView;
use crate::ui::task_dialog::TaskFormView;
use crate::ui::{
    status_pill, star_color, tone_danger, tone_frozen, tone_neutral, tone_running, tone_success,
    tone_warning,
};
use crate::win_util;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskFilter {
    All,
    Marked,
    Frozen,
    Abnormal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneLayout {
    Split,
    TasksFull,
    LogsFull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogScope {
    SelectedTask,
    AllTasks,
}

#[derive(Clone)]
pub struct TrayController {
    pub show_id: MenuId,
    pub pause_id: MenuId,
    pub quit_id: MenuId,
    pub pause_item: MenuItem,
    pub force_quit: Arc<AtomicBool>,
}

pub struct TaskBellView {
    engine: TaskEngine,
    tray: Option<TrayController>,
    tasks: Vec<Task>,
    logs: Vec<RunLog>,
    settings: AppSettings,
    last_revision: u64,

    // Task view state
    task_search_input: Entity<InputState>,
    task_filter: TaskFilter,
    selected_task_id: Option<i64>,
    checked_task_ids: HashSet<i64>,

    // Log view state
    log_search_input: Entity<InputState>,
    log_scope: LogScope,
    log_filter: LogFilter,

    // Mutually-exclusive pane layout + persistent resizable state
    pane_layout: PaneLayout,
    split_state: Entity<ResizableState>,

    // Subscriptions
    _subs: Vec<Subscription>,
}

impl TaskBellView {
    pub fn new(
        engine: TaskEngine,
        tray: Option<TrayController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let task_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索任务名、路径或备注...")
                .clean_on_escape()
        });
        let log_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索执行日志或 stderr...")
                .clean_on_escape()
        });
        let split_state = cx.new(|_| ResizableState::default());

        let sub_task_search = cx.subscribe(&task_search_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let sub_log_search = cx.subscribe(&log_search_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.reload_logs(cx);
                cx.notify();
            }
        });

        let settings = engine.settings();
        let last_revision = engine.revision();
        let tasks = engine.db().list_tasks().unwrap_or_default();
        let selected_task_id = tasks.first().map(|t| t.id);

        let mut view = Self {
            engine,
            tray,
            tasks,
            logs: Vec::new(),
            settings,
            last_revision,
            task_search_input,
            task_filter: TaskFilter::All,
            selected_task_id,
            checked_task_ids: HashSet::new(),
            log_search_input,
            log_scope: LogScope::SelectedTask,
            log_filter: LogFilter::All,
            pane_layout: PaneLayout::Split,
            split_state,
            _subs: vec![sub_task_search, sub_log_search],
        };
        view.reload_logs(cx);
        view.start_poll_loop(window, cx);
        view
    }

    fn start_poll_loop(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut tick: u64 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                tick = tick.wrapping_add(1);

                let ok = this.update_in(cx, |view, window, cx| {
                    view.drain_tray_events(window, cx);

                    let cur_rev = view.engine.revision();
                    let changed = cur_rev != view.last_revision;
                    if changed {
                        view.last_revision = cur_rev;
                        view.reload_all(cx);
                        cx.notify();
                    } else if tick % 5 == 0 {
                        // 1-second UI tick for countdown & running task elapsed duration
                        cx.notify();
                    }
                });

                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn drain_tray_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button: TrayMouseButton::Left,
                    button_state: TrayMouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: TrayMouseButton::Left,
                    ..
                } => {
                    win_util::show_main_window();
                }
                _ => {}
            }
        }

        let Some(tray) = self.tray.clone() else {
            return;
        };
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == tray.show_id {
                win_util::show_main_window();
            } else if ev.id == tray.pause_id {
                self.toggle_global_pause(window, cx);
            } else if ev.id == tray.quit_id {
                tray.force_quit.store(true, Ordering::SeqCst);
                self.engine.shutdown();
                cx.quit();
            }
        }
    }

    fn reload_all(&mut self, cx: &App) {
        self.settings = self.engine.settings();
        if let Some(tray) = &self.tray {
            let label = if self.settings.scheduler_paused {
                "恢复自动调度"
            } else {
                "暂停自动调度"
            };
            tray.pause_item.set_text(label);
        }
        self.tasks = self.engine.db().list_tasks().unwrap_or_default();

        // Keep selection valid
        if let Some(sel) = self.selected_task_id {
            if !self.tasks.iter().any(|t| t.id == sel) {
                self.selected_task_id = self.tasks.first().map(|t| t.id);
            }
        } else {
            self.selected_task_id = self.tasks.first().map(|t| t.id);
        }
        let valid_ids: HashSet<i64> = self.tasks.iter().map(|t| t.id).collect();
        self.checked_task_ids.retain(|id| valid_ids.contains(id));

        self.reload_logs(cx);
    }

    fn reload_logs(&mut self, cx: &App) {
        let task_id = match self.log_scope {
            LogScope::SelectedTask => self.selected_task_id,
            LogScope::AllTasks => None,
        };
        let keyword = self.log_search_input.read(cx).value().to_string();
        let query = LogQuery {
            task_id,
            keyword,
            filter: self.log_filter,
            limit: 300,
        };
        self.logs = self.engine.db().query_logs(&query).unwrap_or_default();
    }

    fn toggle_global_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.scheduler_paused = !self.settings.scheduler_paused;
        if let Err(e) = self.engine.db().save_settings(&self.settings) {
            window.push_notification(Notification::error(format!("保存状态失败: {e}")), cx);
            return;
        }
        self.engine.update_settings(self.settings.clone());
        let msg = if self.settings.scheduler_paused {
            "已全局暂停自动调度（手动执行不受影响）"
        } else {
            "已恢复自动调度"
        };
        window.push_notification(Notification::info(msg), cx);
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.dark_mode = !self.settings.dark_mode;
        let mode = if self.settings.dark_mode {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        let _ = self.engine.db().save_settings(&self.settings);
        self.engine.update_settings(self.settings.clone());
        cx.notify();
    }

    fn open_task_dialog(
        &mut self,
        editing_id: Option<i64>,
        initial: TaskInput,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = cx.new(|cx| TaskFormView::new(initial, window, cx));
        let engine = self.engine.clone();
        let view = cx.entity().clone();

        window.open_dialog(cx, move |dialog, _, _| {
            let form_for_ok = form.clone();
            let engine_for_ok = engine.clone();
            let view_for_ok = view.clone();

            dialog
                .title(title)
                .w(px(620.))
                .overlay_closable(false)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("保存")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("取消")
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let validated = form_for_ok.update(cx, |f, cx| {
                        let res = f.collect_and_validate(cx);
                        cx.notify();
                        res
                    });
                    let input = match validated {
                        Ok(i) => i,
                        Err(_) => return false,
                    };

                    let save_res = match editing_id {
                        Some(id) => engine_for_ok.db().update_task(id, &input).map(|_| id),
                        None => engine_for_ok.db().create_task(&input),
                    };

                    match save_res {
                        Ok(saved_id) => {
                            engine_for_ok.notify_changed();
                            view_for_ok.update(cx, |v, cx| {
                                v.selected_task_id = Some(saved_id);
                                v.reload_all(cx);
                                cx.notify();
                            });
                            let msg = if editing_id.is_some() {
                                format!("已更新任务「{}」", input.name.trim())
                            } else {
                                format!("已新建任务「{}」", input.name.trim())
                            };
                            window.push_notification(Notification::success(msg), cx);
                            true
                        }
                        Err(e) => {
                            window.push_notification(Notification::error(format!("保存失败: {e}")), cx);
                            false
                        }
                    }
                })
                .child(form.clone())
        });
    }

    fn open_settings_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings_view = cx.new(|cx| SettingsView::new(self.engine.clone(), window, cx));
        let main_view = cx.entity().clone();

        window.open_dialog(cx, move |dialog, _, _| {
            let sv = settings_view.clone();
            let mv = main_view.clone();
            dialog
                .title("TaskBell 设置")
                .w(px(520.))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("保存设置")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("关闭")
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let res = sv.update(cx, |s, cx| s.save_and_apply(window, cx));
                    match res {
                        Ok(()) => {
                            mv.update(cx, |v, cx| {
                                v.reload_all(cx);
                                cx.notify();
                            });
                            window.push_notification(Notification::success("设置已保存"), cx);
                            true
                        }
                        Err(err) => {
                            window.push_notification(Notification::error(err), cx);
                            false
                        }
                    }
                })
                .child(settings_view.clone())
        });
    }

    fn confirm_delete_task(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let name = task.name.clone();
        let id = task.id;
        window.open_dialog(cx, move |dialog, _, _| {
            let engine_ok = engine.clone();
            let name_ok = name.clone();
            dialog
                .title("删除任务")
                .w(px(400.))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("确认删除")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("取消")
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let _ = engine_ok.stop_task(id);
                    match engine_ok.db().delete_task(id) {
                        Ok(()) => {
                            engine_ok.notify_changed();
                            window.push_notification(
                                Notification::info(format!("已删除任务「{}」", name_ok)),
                                cx,
                            );
                            true
                        }
                        Err(e) => {
                            window.push_notification(Notification::error(format!("删除失败: {e}")), cx);
                            false
                        }
                    }
                })
                .child(
                    div()
                        .text_sm()
                        .child(format!("确定删除任务「{}」吗？此操作无法撤销。", task.name)),
                )
        });
    }

    fn confirm_clear_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let target_task = match self.log_scope {
            LogScope::SelectedTask => self.selected_task_id,
            LogScope::AllTasks => None,
        };
        let desc = match target_task {
            Some(tid) => {
                let name = self
                    .tasks
                    .iter()
                    .find(|t| t.id == tid)
                    .map(|t| t.name.as_str())
                    .unwrap_or("当前任务");
                format!("将清空「{name}」的所有历史执行日志（运行中的记录会保留）。")
            }
            None => "将清空全部历史执行日志（运行中的记录会保留）。".to_string(),
        };

        window.open_dialog(cx, move |dialog, _, _| {
            let engine_ok = engine.clone();
            dialog
                .title("清空执行日志")
                .w(px(400.))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("清空")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("取消")
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    match engine_ok.db().clear_logs(target_task) {
                        Ok(n) => {
                            engine_ok.notify_changed();
                            window.push_notification(
                                Notification::info(format!("已清空 {n} 条执行日志")),
                                cx,
                            );
                            true
                        }
                        Err(e) => {
                            window.push_notification(Notification::error(format!("清空失败: {e}")), cx);
                            false
                        }
                    }
                })
                .child(div().text_sm().child(desc.clone()))
        });
    }

    fn is_task_abnormal(&self, t: &Task, now: chrono::DateTime<Local>) -> bool {
        if t.last_status.map(|s| s.is_error()).unwrap_or(false) {
            return true;
        }
        self.settings.check_missed_runs && is_task_missed(t, now)
    }

    fn filtered_tasks(&self, cx: &App, now: chrono::DateTime<Local>) -> Vec<&Task> {
        let kw = self.task_search_input.read(cx).value().trim().to_lowercase();
        self.tasks
            .iter()
            .filter(|t| {
                let pass_filter = match self.task_filter {
                    TaskFilter::All => true,
                    TaskFilter::Marked => t.marked,
                    TaskFilter::Frozen => t.frozen,
                    TaskFilter::Abnormal => self.is_task_abnormal(t, now),
                };
                if !pass_filter {
                    return false;
                }
                if kw.is_empty() {
                    return true;
                }
                t.name.to_lowercase().contains(&kw)
                    || t.program.to_lowercase().contains(&kw)
                    || t.remark.to_lowercase().contains(&kw)
            })
            .collect()
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let paused = self.settings.scheduler_paused;
        let tone = if paused {
            tone_warning(cx)
        } else {
            tone_success(cx)
        };
        let running_n = self.engine.running_count();

        TitleBar::new().child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .w_full()
                .pr_2()
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    Icon::new(IconName::Bell)
                                        .small()
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(theme.foreground)
                                        .child("TaskBell"),
                                ),
                        )
                        .child(
                            div()
                                .id("global-pause-pill")
                                .h_flex()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .h(px(21.))
                                .rounded_full()
                                .border_1()
                                .border_color(tone.border)
                                .bg(tone.bg)
                                .text_color(tone.fg)
                                .text_xs()
                                .font_medium()
                                .cursor_pointer()
                                .child(div().size(px(6.)).rounded_full().bg(tone.dot))
                                .child(if paused {
                                    "调度已暂停（点击恢复）".to_string()
                                } else if running_n > 0 {
                                    format!("调度运行中 · {running_n} 个执行中")
                                } else {
                                    "调度运行中".to_string()
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_global_pause(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("title-theme-toggle")
                                .xsmall()
                                .ghost()
                                .icon(if self.settings.dark_mode {
                                    IconName::Sun
                                } else {
                                    IconName::Moon
                                })
                                .tooltip(if self.settings.dark_mode {
                                    "切换浅色外观"
                                } else {
                                    "切换深色外观"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_theme(window, cx);
                                })),
                        )
                        .child(
                            Button::new("title-settings")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Settings)
                                .tooltip("设置与配置备份")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_settings_dialog(window, cx);
                                })),
                        ),
                ),
        )
    }

    fn render_toolbar(
        &self,
        now: chrono::DateTime<Local>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let total = self.tasks.len();
        let marked_n = self.tasks.iter().filter(|t| t.marked).count();
        let frozen_n = self.tasks.iter().filter(|t| t.frozen).count();
        let abnormal_n = self
            .tasks
            .iter()
            .filter(|t| self.is_task_abnormal(t, now))
            .count();
        let any_unfrozen = self.tasks.iter().any(|t| !t.frozen);
        let checked_n = self.checked_task_ids.len();

        let filter_pill = |id: &'static str,
                           label: String,
                           active: bool,
                           warn_accent: bool,
                           icon: Option<Icon>,
                           target: TaskFilter| {
            let mut el = div()
                .id(id)
                .h_flex()
                .items_center()
                .gap_1()
                .px_2p5()
                .h(px(28.))
                .rounded_md()
                .border_1()
                .text_xs()
                .font_medium()
                .cursor_pointer();

            if active {
                el = el
                    .bg(theme.primary)
                    .border_color(theme.primary)
                    .text_color(theme.primary_foreground);
            } else if warn_accent {
                let d = tone_danger(cx);
                el = el
                    .bg(d.bg)
                    .border_color(d.border)
                    .text_color(d.fg)
                    .hover(|s| s.opacity(0.88));
            } else {
                el = el
                    .bg(theme.background)
                    .border_color(theme.border)
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.accent).text_color(theme.foreground));
            }
            if let Some(ic) = icon {
                el = el.child(ic.xsmall());
            }
            el.child(label).on_click(cx.listener(move |this, _, _, cx| {
                this.task_filter = target;
                cx.notify();
            }))
        };

        div()
            .h_flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_2()
            .bg(theme.secondary.opacity(0.45))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().w(px(230.)).child(
                            Input::new(&self.task_search_input)
                                .small()
                                .cleanable(true)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(filter_pill(
                                "flt-all",
                                format!("全部 {total}"),
                                self.task_filter == TaskFilter::All,
                                false,
                                None,
                                TaskFilter::All,
                            ))
                            .child(filter_pill(
                                "flt-marked",
                                format!("已标记 {marked_n}"),
                                self.task_filter == TaskFilter::Marked,
                                false,
                                Some(Icon::new(IconName::Star)),
                                TaskFilter::Marked,
                            ))
                            .child(filter_pill(
                                "flt-frozen",
                                format!("已冻结 {frozen_n}"),
                                self.task_filter == TaskFilter::Frozen,
                                false,
                                Some(icons::snowflake()),
                                TaskFilter::Frozen,
                            ))
                            .child(filter_pill(
                                "flt-abnormal",
                                format!("异常 {abnormal_n}"),
                                self.task_filter == TaskFilter::Abnormal,
                                abnormal_n > 0,
                                Some(Icon::new(IconName::TriangleAlert)),
                                TaskFilter::Abnormal,
                            )),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .when(checked_n > 0, |d| {
                        let ids: Vec<i64> = self.checked_task_ids.iter().copied().collect();
                        let ids_freeze = ids.clone();
                        let ids_unfreeze = ids;
                        d.child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(theme.accent)
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .child(format!("已选 {checked_n} 项")),
                                )
                                .child(
                                    Button::new("batch-freeze")
                                        .xsmall()
                                        .ghost()
                                        .icon(icons::snowflake())
                                        .label("冻结")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Ok(n) =
                                                this.engine.db().set_tasks_frozen_batch(&ids_freeze, true)
                                            {
                                                this.checked_task_ids.clear();
                                                this.engine.notify_changed();
                                                window.push_notification(
                                                    Notification::info(format!("已冻结 {n} 个任务")),
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("batch-unfreeze")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Sun)
                                        .label("解冻")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Ok(n) =
                                                this.engine.db().set_tasks_frozen_batch(&ids_unfreeze, false)
                                            {
                                                this.checked_task_ids.clear();
                                                this.engine.notify_changed();
                                                window.push_notification(
                                                    Notification::info(format!("已解冻 {n} 个任务")),
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("batch-clear")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Close)
                                        .tooltip("取消选择")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.checked_task_ids.clear();
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when(checked_n == 0 && total > 0, |d| {
                        d.child(
                            Button::new("toggle-freeze-all")
                                .small()
                                .outline()
                                .icon(if any_unfrozen {
                                    icons::snowflake()
                                } else {
                                    Icon::new(IconName::Sun)
                                })
                                .label(if any_unfrozen {
                                    "全部冻结"
                                } else {
                                    "全部解冻"
                                })
                                .tooltip(if any_unfrozen {
                                    "放假/停机前一键暂停所有任务"
                                } else {
                                    "一键恢复全部已冻结任务"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let target_freeze = any_unfrozen;
                                    match this.engine.db().set_all_frozen(target_freeze) {
                                        Ok(n) => {
                                            this.engine.notify_changed();
                                            let msg = if target_freeze {
                                                format!("已冻结 {n} 个任务")
                                            } else {
                                                format!("已解冻 {n} 个任务")
                                            };
                                            window.push_notification(Notification::info(msg), cx);
                                        }
                                        Err(e) => {
                                            window.push_notification(
                                                Notification::error(format!("操作失败: {e}")),
                                                cx,
                                            );
                                        }
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("btn-new-task")
                            .small()
                            .primary()
                            .icon(IconName::Plus)
                            .label("新建任务")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_task_dialog(
                                    None,
                                    TaskInput::default(),
                                    "新建任务",
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
    }

    fn render_audit_strip(
        &self,
        audit: &AuditSummary,
        now: chrono::DateTime<Local>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let has_issues = audit.has_issues();
        let (strip_bg, strip_border, text_col) = if has_issues {
            let tone = if !audit.failed_tasks.is_empty() {
                tone_danger(cx)
            } else {
                tone_warning(cx)
            };
            (tone.bg, tone.border, tone.fg)
        } else {
            (theme.background, theme.border, theme.muted_foreground)
        };

        let left_summary = if audit.marked_total == 0 {
            "巡检提示：点击任务左侧星标即可纳入上次运行结果巡检".to_string()
        } else if !has_issues {
            format!(
                "已标记巡检正常 · 最近运行全部通过 ({}/{})",
                audit.marked_total, audit.marked_total
            )
        } else {
            let mut parts = Vec::new();
            if !audit.failed_tasks.is_empty() {
                let names: Vec<&str> = audit
                    .failed_tasks
                    .iter()
                    .take(3)
                    .map(|(_, n)| n.as_str())
                    .collect();
                let suffix = if audit.failed_tasks.len() > 3 { " 等" } else { "" };
                parts.push(format!(
                    "{} 个失败 ({}{})",
                    audit.failed_tasks.len(),
                    names.join("、"),
                    suffix
                ));
            }
            if !audit.missed_tasks.is_empty() {
                let names: Vec<&str> = audit
                    .missed_tasks
                    .iter()
                    .take(3)
                    .map(|(_, n)| n.as_str())
                    .collect();
                let suffix = if audit.missed_tasks.len() > 3 { " 等" } else { "" };
                parts.push(format!(
                    "{} 个漏跑 ({}{})",
                    audit.missed_tasks.len(),
                    names.join("、"),
                    suffix
                ));
            }
            format!("已标记巡检异常 · {}", parts.join("  ·  "))
        };

        let right_upcoming = if self.settings.scheduler_paused {
            "自动调度已全局暂停".to_string()
        } else if let Some((_, name, next_dt)) = next_upcoming_task(&self.tasks, now) {
            let diff = (next_dt - now).num_seconds();
            format!(
                "下个触发: {} {} ({})",
                next_dt.format("%H:%M:%S"),
                name,
                format_countdown(diff)
            )
        } else {
            "当前无待触发排程".to_string()
        };

        let first_issue = audit.first_issue_task_id();

        div()
            .h_flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .h(px(34.))
            .bg(strip_bg)
            .border_b_1()
            .border_color(strip_border)
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(if has_issues {
                        Icon::new(IconName::TriangleAlert)
                            .xsmall()
                            .text_color(text_col)
                    } else if audit.marked_total > 0 {
                        Icon::new(IconName::CircleCheck)
                            .xsmall()
                            .text_color(tone_success(cx).dot)
                    } else {
                        Icon::new(IconName::Info)
                            .xsmall()
                            .text_color(theme.muted_foreground)
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(text_col)
                            .truncate()
                            .child(left_summary),
                    )
                    .when(has_issues, |d| {
                        d.child(
                            div()
                                .id("audit-locate-btn")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(strip_border)
                                .text_xs()
                                .font_medium()
                                .text_color(text_col)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.8))
                                .child("定位异常")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.task_filter = TaskFilter::Abnormal;
                                    if let Some(id) = first_issue {
                                        this.selected_task_id = Some(id);
                                        this.log_scope = LogScope::SelectedTask;
                                        this.reload_logs(cx);
                                    }
                                    if this.pane_layout == PaneLayout::LogsFull {
                                        this.pane_layout = PaneLayout::Split;
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(icons::clock().xsmall())
                    .child(right_upcoming),
            )
    }

    fn render_task_pane(&self, now: chrono::DateTime<Local>, cx: &mut Context<Self>) -> Div {
        let filtered_owned: Vec<Task> = self
            .filtered_tasks(cx, now)
            .into_iter()
            .cloned()
            .collect();
        let visible_ids: Vec<i64> = filtered_owned.iter().map(|t| t.id).collect();
        let all_visible_checked = !visible_ids.is_empty()
            && visible_ids
                .iter()
                .all(|id| self.checked_task_ids.contains(id));
        let is_full = self.pane_layout == PaneLayout::TasksFull;
        let filtered_len = filtered_owned.len();

        let body_el = if filtered_owned.is_empty() {
            self.render_task_empty_state(cx).into_any_element()
        } else {
            let mut rows = Vec::with_capacity(filtered_owned.len());
            for task in &filtered_owned {
                rows.push(self.render_task_row(task, now, cx));
            }
            div()
                .id("task-table-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .v_flex()
                .children(rows)
                .into_any_element()
        };

        let theme = cx.theme();

        div()
            .v_flex()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            // Panel Header
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .h(px(34.))
                    .bg(theme.table_head)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child("任务列表"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded_full()
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{}", filtered_len)),
                            ),
                    )
                    .child(
                        Button::new("toggle-tasks-full")
                            .xsmall()
                            .ghost()
                            .icon(if is_full {
                                IconName::Minimize
                            } else {
                                IconName::Maximize
                            })
                            .label(if is_full { "恢复分屏" } else { "展开任务" })
                            .tooltip(if is_full {
                                "恢复任务与日志分屏"
                            } else {
                                "全屏展开任务列表并折叠日志面板"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane_layout = if this.pane_layout == PaneLayout::TasksFull {
                                    PaneLayout::Split
                                } else {
                                    PaneLayout::TasksFull
                                };
                                cx.notify();
                            })),
                    ),
            )
            // Sticky Column Header
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .px_4()
                    .h(px(30.))
                    .bg(theme.table_head.opacity(0.65))
                    .border_b_1()
                    .border_color(theme.table_row_border)
                    .text_xs()
                    .font_medium()
                    .text_color(theme.table_head_foreground)
                    .child(
                        div().w(px(28.)).flex_shrink_0().child(
                            Checkbox::new("chk-all-visible")
                                .checked(all_visible_checked)
                                .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                    if *checked {
                                        for id in &visible_ids {
                                            this.checked_task_ids.insert(*id);
                                        }
                                    } else {
                                        for id in &visible_ids {
                                            this.checked_task_ids.remove(id);
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(div().w(px(40.)).flex_shrink_0().child("标记"))
                    .child(div().flex_1().min_w(px(180.)).pr_2().child("任务名称 / 目标"))
                    .child(div().w(px(148.)).flex_shrink_0().child("调度规则"))
                    .child(div().w(px(126.)).flex_shrink_0().child("上次执行"))
                    .child(div().w(px(96.)).flex_shrink_0().child("状态"))
                    .child(
                        div()
                            .w(px(68.))
                            .flex_shrink_0()
                            .text_right()
                            .pr_2()
                            .child("耗时"),
                    )
                    .child(
                        div()
                            .w(px(164.))
                            .flex_shrink_0()
                            .text_right()
                            .child("操作"),
                    ),
            )
            // Scrollable Rows or Empty State
            .child(body_el)
    }

    fn render_task_empty_state(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let has_any = !self.tasks.is_empty();
        div()
            .flex_1()
            .v_flex()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .child(
                div()
                    .size(px(44.))
                    .rounded_full()
                    .bg(theme.secondary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if has_any {
                            IconName::Search
                        } else {
                            IconName::Bell
                        })
                        .size(px(20.))
                        .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                div()
                    .v_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(if has_any {
                                "没有匹配当前筛选条件的任务"
                            } else {
                                "还没有定时任务"
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if has_any {
                                "尝试清空搜索关键字或切换顶部状态筛选"
                            } else {
                                "添加本地脚本或桌面程序，按秒级时间或 6 位 Cron 准点执行"
                            }),
                    ),
            )
            .child(if has_any {
                Button::new("empty-reset-filter")
                    .small()
                    .outline()
                    .label("重置筛选")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.task_filter = TaskFilter::All;
                        this.task_search_input.update(cx, |s, cx| {
                            s.set_value(String::new(), window, cx);
                        });
                        cx.notify();
                    }))
            } else {
                Button::new("empty-create-task")
                    .small()
                    .primary()
                    .icon(IconName::Plus)
                    .label("新建第一个任务")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_task_dialog(None, TaskInput::default(), "新建任务", window, cx);
                    }))
            })
    }

    fn render_task_row(
        &self,
        task: &Task,
        now: chrono::DateTime<Local>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let task_id = task.id;
        let is_selected = self.selected_task_id == Some(task_id);
        let is_checked = self.checked_task_ids.contains(&task_id);
        let is_running = self.engine.is_running(task_id);
        let missed = self.settings.check_missed_runs && is_task_missed(task, now);
        let sched_text = format_schedule_summary(task);

        let last_run_text = if is_running {
            "正在运行...".to_string()
        } else if let Some(ts) = task.last_run_at {
            format_relative_ts(ts, now)
        } else {
            "从未运行".to_string()
        };

        let duration_text = if is_running {
            self.engine
                .running_elapsed_ms(task_id)
                .map(format_duration)
                .unwrap_or_else(|| "0ms".to_string())
        } else if task.frozen && task.last_duration_ms.is_none() {
            "-".to_string()
        } else {
            task.last_duration_ms
                .map(format_duration)
                .unwrap_or_else(|| "-".to_string())
        };

        let badge = if is_running {
            status_pill("运行中", tone_running(cx), None)
        } else if task.frozen {
            status_pill("已冻结", tone_frozen(cx), Some(icons::snowflake()))
        } else if let Some(st) = task.last_status {
            match st {
                RunStatus::Success => {
                    if missed {
                        status_pill("漏跑", tone_warning(cx), None)
                    } else {
                        status_pill("成功", tone_success(cx), None)
                    }
                }
                RunStatus::Failed => {
                    let lbl = match task.last_exit_code {
                        Some(code) => format!("失败({code})"),
                        None => "失败".to_string(),
                    };
                    status_pill(lbl, tone_danger(cx), None)
                }
                RunStatus::Timeout => status_pill("超时", tone_danger(cx), None),
                RunStatus::Stopped => status_pill("已停止", tone_neutral(cx), None),
                RunStatus::Running => status_pill("运行中", tone_running(cx), None),
                RunStatus::Skipped => status_pill("已跳过", tone_neutral(cx), None),
            }
        } else if missed {
            status_pill("漏跑", tone_warning(cx), None)
        } else {
            status_pill("待执行", tone_neutral(cx), None)
        };

        let subtitle = if !task.remark.is_empty() {
            format!("{} · {}", task.remark, task.program)
        } else {
            task.program.clone()
        };

        let task_for_edit = task.clone();
        let task_for_dup = task.clone();
        let task_for_del = task.clone();
        let prog_for_open = task.program.clone();
        let cur_marked = task.marked;
        let cur_frozen = task.frozen;

        let row_bg = if is_selected {
            theme.table_active
        } else {
            theme.background
        };

        div()
            .id(("task-row", task_id as u64))
            .h_flex()
            .items_center()
            .px_4()
            .py_1p5()
            .min_h(px(46.))
            .bg(row_bg)
            .border_b_1()
            .border_color(theme.table_row_border)
            .hover(|s| {
                if is_selected {
                    s.bg(theme.table_active)
                } else {
                    s.bg(theme.table_hover)
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.selected_task_id != Some(task_id) {
                    this.selected_task_id = Some(task_id);
                    if this.log_scope == LogScope::SelectedTask {
                        this.reload_logs(cx);
                    }
                    cx.notify();
                }
            }))
            // Checkbox
            .child(
                div()
                    .w(px(28.))
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Checkbox::new(("chk-task", task_id as u64))
                            .checked(is_checked)
                            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                if *checked {
                                    this.checked_task_ids.insert(task_id);
                                } else {
                                    this.checked_task_ids.remove(&task_id);
                                }
                                cx.notify();
                            })),
                    ),
            )
            // Star mark toggle
            .child(
                div()
                    .w(px(40.))
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id(("star-btn", task_id as u64))
                            .size(px(22.))
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent))
                            .child(if cur_marked {
                                Icon::new(IconName::StarFill)
                                    .xsmall()
                                    .text_color(star_color(cx))
                            } else {
                                Icon::new(IconName::Star)
                                    .xsmall()
                                    .text_color(theme.muted_foreground.opacity(0.5))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.engine.db().set_task_marked(task_id, !cur_marked);
                                this.engine.notify_changed();
                                cx.notify();
                            })),
                    ),
            )
            // Name + mode pill + program/remark subtitle
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .min_w(px(180.))
                    .pr_2()
                    .gap_0p5()
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(if cur_frozen {
                                        theme.muted_foreground
                                    } else {
                                        theme.foreground
                                    })
                                    .truncate()
                                    .child(task.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .bg(theme.secondary)
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_color(theme.muted_foreground)
                                    .text_size(px(10.))
                                    .child(match task.launch_mode {
                                        LaunchMode::Script => "脚本",
                                        LaunchMode::GuiApp => "GUI",
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(subtitle),
                    ),
            )
            // Schedule summary
            .child(
                div()
                    .w(px(148.))
                    .flex_shrink_0()
                    .pr_2()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(if cur_frozen {
                        theme.muted_foreground
                    } else {
                        theme.foreground
                    })
                    .truncate()
                    .child(sched_text),
            )
            // Last run time
            .child(
                div()
                    .w(px(126.))
                    .flex_shrink_0()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(last_run_text),
            )
            // Status badge
            .child(div().w(px(96.)).flex_shrink_0().h_flex().child(badge))
            // Duration
            .child(
                div()
                    .w(px(68.))
                    .flex_shrink_0()
                    .text_right()
                    .pr_2()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(duration_text),
            )
            // Inline Actions
            .child(
                div()
                    .w(px(164.))
                    .flex_shrink_0()
                    .h_flex()
                    .justify_end()
                    .items_center()
                    .gap_0p5()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Run / Stop
                    .child(if is_running {
                        Button::new(("stop", task_id as u64))
                            .xsmall()
                            .ghost()
                            .danger()
                            .icon(IconName::Square)
                            .tooltip("停止运行中的任务")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.engine.stop_task(task_id) {
                                    window.push_notification(
                                        Notification::info("已发送停止指令"),
                                        cx,
                                    );
                                }
                            }))
                    } else {
                        Button::new(("run", task_id as u64))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Play)
                            .tooltip("立即手动执行")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.selected_task_id = Some(task_id);
                                if let Err(e) = this.engine.trigger_manual(task_id) {
                                    window.push_notification(
                                        Notification::error(format!("触发失败: {e}")),
                                        cx,
                                    );
                                }
                            }))
                    })
                    // Freeze / Unfreeze
                    .child(
                        Button::new(("freeze", task_id as u64))
                            .xsmall()
                            .ghost()
                            .icon(if cur_frozen {
                                Icon::new(IconName::Sun)
                            } else {
                                icons::snowflake()
                            })
                            .tooltip(if cur_frozen {
                                "取消冻结（恢复自动调度）"
                            } else {
                                "冻结任务（暂停自动调度）"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Ok(()) =
                                    this.engine.db().set_task_frozen(task_id, !cur_frozen)
                                {
                                    this.engine.notify_changed();
                                    let msg = if !cur_frozen {
                                        "已冻结该任务"
                                    } else {
                                        "已取消冻结"
                                    };
                                    window.push_notification(Notification::info(msg), cx);
                                }
                            })),
                    )
                    // Edit
                    .child(
                        Button::new(("edit", task_id as u64))
                            .xsmall()
                            .ghost()
                            .icon(icons::pencil())
                            .tooltip("编辑任务")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_task_dialog(
                                    Some(task_for_edit.id),
                                    TaskInput::from(&task_for_edit),
                                    "编辑任务",
                                    window,
                                    cx,
                                );
                            })),
                    )
                    // Duplicate
                    .child(
                        Button::new(("dup", task_id as u64))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Copy)
                            .tooltip("复制任务")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let mut copy = TaskInput::from(&task_for_dup);
                                copy.name = format!("{} (副本)", copy.name);
                                this.open_task_dialog(None, copy, "复制任务", window, cx);
                            })),
                    )
                    // Open containing folder
                    .child(
                        Button::new(("open-dir", task_id as u64))
                            .xsmall()
                            .ghost()
                            .icon(IconName::FolderOpen)
                            .tooltip("打开目标所在文件夹")
                            .on_click(move |_, _, _| {
                                win_util::open_path_in_explorer(&prog_for_open);
                            }),
                    )
                    // Delete
                    .child(
                        Button::new(("del", task_id as u64))
                            .xsmall()
                            .ghost()
                            .icon(icons::trash())
                            .tooltip("删除任务")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.confirm_delete_task(task_for_del.clone(), window, cx);
                            })),
                    ),
            )
    }

    fn render_log_pane(&self, cx: &mut Context<Self>) -> Div {
        let is_full = self.pane_layout == PaneLayout::LogsFull;
        let selected_name = self
            .selected_task_id
            .and_then(|id| self.tasks.iter().find(|t| t.id == id))
            .map(|t| t.name.clone());

        let logs_body = if self.logs.is_empty() {
            div()
                .flex_1()
                .v_flex()
                .items_center()
                .justify_center()
                .gap_1p5()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    Icon::new(IconName::FileText)
                        .size(px(20.))
                        .text_color(cx.theme().muted_foreground.opacity(0.6)),
                )
                .child("暂无匹配的执行日志（仅记录 TaskBell 执行事件与 stderr 错误输出）")
                .into_any_element()
        } else {
            let logs_snapshot = self.logs.clone();
            let mut rows = Vec::with_capacity(logs_snapshot.len());
            for log in &logs_snapshot {
                rows.push(self.render_log_row(log, cx));
            }
            div()
                .id("log-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .v_flex()
                .children(rows)
                .into_any_element()
        };

        let theme = cx.theme();

        let scope_btn = |id: &'static str, label: String, active: bool, scope: LogScope| {
            let mut el = div()
                .id(id)
                .px_2()
                .h(px(24.))
                .max_w(px(210.))
                .rounded_sm()
                .flex()
                .items_center()
                .text_xs()
                .font_medium()
                .cursor_pointer();
            if active {
                el = el
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground);
            } else {
                el = el
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.accent).text_color(theme.foreground));
            }
            el.child(div().truncate().child(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.log_scope = scope;
                    this.reload_logs(cx);
                    cx.notify();
                }))
        };

        let filter_btn = |id: &'static str, label: &'static str, filter: LogFilter| {
            let active = self.log_filter == filter;
            let mut el = div()
                .id(id)
                .px_2()
                .h(px(22.))
                .rounded_sm()
                .flex()
                .items_center()
                .text_xs()
                .cursor_pointer();
            if active {
                el = el
                    .bg(theme.accent)
                    .text_color(theme.foreground)
                    .font_medium()
                    .border_1()
                    .border_color(theme.border);
            } else {
                el = el
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.accent.opacity(0.6)).text_color(theme.foreground));
            }
            el.child(label).on_click(cx.listener(move |this, _, _, cx| {
                this.log_filter = filter;
                this.reload_logs(cx);
                cx.notify();
            }))
        };

        let cur_scope_label = match &selected_name {
            Some(n) => format!("当前任务: {n}"),
            None => "当前任务".to_string(),
        };

        div()
            .v_flex()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            // Log Header Toolbar
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .h(px(38.))
                    .bg(theme.table_head)
                    .border_t_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .flex_shrink_0()
                                    .child("执行日志"),
                            )
                            .child(scope_btn(
                                "log-scope-cur",
                                cur_scope_label,
                                self.log_scope == LogScope::SelectedTask,
                                LogScope::SelectedTask,
                            ))
                            .child(scope_btn(
                                "log-scope-all",
                                "全部日志".to_string(),
                                self.log_scope == LogScope::AllTasks,
                                LogScope::AllTasks,
                            ))
                            .child(div().w(px(1.)).h(px(14.)).bg(theme.border).mx_1())
                            .child(filter_btn("lf-all", "全部", LogFilter::All))
                            .child(filter_btn("lf-failed", "仅失败", LogFilter::Failed))
                            .child(filter_btn("lf-auto", "自动", LogFilter::Auto))
                            .child(filter_btn("lf-manual", "手动", LogFilter::Manual)),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1p5()
                            .flex_shrink_0()
                            .child(
                                div().w(px(190.)).child(
                                    Input::new(&self.log_search_input)
                                        .xsmall()
                                        .cleanable(true)
                                        .prefix(
                                            Icon::new(IconName::Search)
                                                .xsmall()
                                                .text_color(theme.muted_foreground),
                                        ),
                                ),
                            )
                            .child(
                                Button::new("btn-clear-logs")
                                    .xsmall()
                                    .ghost()
                                    .icon(icons::trash())
                                    .tooltip("清空当前范围的历史日志")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_clear_logs(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("toggle-logs-full")
                                    .xsmall()
                                    .ghost()
                                    .icon(if is_full {
                                        IconName::Minimize
                                    } else {
                                        IconName::Maximize
                                    })
                                    .label(if is_full { "恢复分屏" } else { "展开日志" })
                                    .tooltip(if is_full {
                                        "恢复任务与日志分屏"
                                    } else {
                                        "全屏展开日志并折叠任务列表"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pane_layout = if this.pane_layout == PaneLayout::LogsFull {
                                            PaneLayout::Split
                                        } else {
                                            PaneLayout::LogsFull
                                        };
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Scrollable Log Body
            .child(logs_body)
    }

    fn render_log_row(&self, log: &RunLog, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let tone = match log.status {
            RunStatus::Success => tone_success(cx),
            RunStatus::Failed | RunStatus::Timeout => tone_danger(cx),
            RunStatus::Running => tone_running(cx),
            RunStatus::Stopped | RunStatus::Skipped => tone_neutral(cx),
        };
        let ts = format_full_ts(log.started_at);
        let meta = match (log.duration_ms, log.exit_code) {
            (Some(d), Some(code)) => format!("{} · exit {}", format_duration(d), code),
            (Some(d), None) => format_duration(d),
            (None, Some(code)) => format!("exit {}", code),
            (None, None) => String::new(),
        };
        let has_stderr = !log.stderr.trim().is_empty();
        let stderr_copy = log.stderr.clone();
        let task_id = log.task_id;
        let show_task_name = self.log_scope == LogScope::AllTasks;

        div()
            .v_flex()
            .gap_1p5()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.table_row_border)
            .hover(|s| s.bg(theme.table_hover.opacity(0.5)))
            // Top metadata line
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .flex_shrink_0()
                                    .child(ts),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .bg(theme.secondary)
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .flex_shrink_0()
                                    .child(log.trigger_kind.label()),
                            )
                            .child(status_pill(log.status.label(), tone, None))
                            .when(show_task_name, |d| {
                                d.child(
                                    div()
                                        .id(("log-jump-task", log.id as u64))
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(theme.foreground)
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(theme.primary))
                                        .child(log.task_name.clone())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_task_id = Some(task_id);
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(log.message.clone()),
                            ),
                    )
                    .when(!meta.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(meta),
                        )
                    }),
            )
            // Optional stderr block
            .when(has_stderr, |d| {
                let err_tone = tone_danger(cx);
                d.child(
                    div()
                        .v_flex()
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .bg(err_tone.bg.opacity(0.65))
                        .border_1()
                        .border_color(err_tone.border)
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .font_semibold()
                                        .text_color(err_tone.fg)
                                        .child("STDERR"),
                                )
                                .child(
                                    Button::new(("copy-stderr", log.id as u64))
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Copy)
                                        .label("复制")
                                        .on_click(move |_, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                stderr_copy.clone(),
                                            ));
                                            window.push_notification(
                                                Notification::info("已复制 stderr 到剪贴板"),
                                                cx,
                                            );
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(err_tone.fg)
                                .child(log.stderr.clone()),
                        ),
                )
            })
    }

    fn render_collapsed_log_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        div()
            .id("collapsed-log-bar")
            .h_flex()
            .items_center()
            .justify_between()
            .px_4()
            .h(px(34.))
            .bg(theme.table_head)
            .border_t_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(|s| s.bg(theme.accent.opacity(0.5)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.pane_layout = PaneLayout::Split;
                cx.notify();
            }))
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ChevronUp)
                            .xsmall()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("执行日志（已折叠）"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("当前范围 {} 条记录 · 点击展开", self.logs.len())),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("bar-restore-from-tasks")
                            .xsmall()
                            .ghost()
                            .label("恢复分屏")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane_layout = PaneLayout::Split;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("bar-full-logs")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Maximize)
                            .label("全屏日志")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane_layout = PaneLayout::LogsFull;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_collapsed_task_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let running = self.engine.running_count();
        div()
            .id("collapsed-task-bar")
            .h_flex()
            .items_center()
            .justify_between()
            .px_4()
            .h(px(34.))
            .bg(theme.table_head)
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(|s| s.bg(theme.accent.opacity(0.5)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.pane_layout = PaneLayout::Split;
                cx.notify();
            }))
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .xsmall()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("任务列表（已折叠）"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "共 {} 项 · {} 个运行中 · 点击展开",
                                self.tasks.len(),
                                running
                            )),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("bar-restore-from-logs")
                            .xsmall()
                            .ghost()
                            .label("恢复分屏")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane_layout = PaneLayout::Split;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("bar-full-tasks")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Maximize)
                            .label("全屏任务")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane_layout = PaneLayout::TasksFull;
                                cx.notify();
                            })),
                    ),
            )
    }
}

impl Render for TaskBellView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Local::now();
        let audit = compute_audit_summary(&self.tasks, self.settings.check_missed_runs, now);
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;

        let body = match self.pane_layout {
            PaneLayout::Split => {
                let task_pane = self.render_task_pane(now, cx);
                let log_pane = self.render_log_pane(cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_resizable("taskbell-main-split")
                            .with_state(&self.split_state)
                            .child(
                                resizable_panel()
                                    .size_range(px(160.)..px(2400.))
                                    .child(task_pane),
                            )
                            .child(
                                resizable_panel()
                                    .size(px(230.))
                                    .size_range(px(130.)..px(2400.))
                                    .child(log_pane),
                            ),
                    )
                    .into_any_element()
            }
            PaneLayout::TasksFull => {
                let task_pane = self.render_task_pane(now, cx);
                let log_bar = self.render_collapsed_log_bar(cx);
                div()
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_h_0().child(task_pane))
                    .child(log_bar)
                    .into_any_element()
            }
            PaneLayout::LogsFull => {
                let task_bar = self.render_collapsed_task_bar(cx);
                let log_pane = self.render_log_pane(cx);
                div()
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(task_bar)
                    .child(div().flex_1().min_h_0().child(log_pane))
                    .into_any_element()
            }
        };

        div()
            .v_flex()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(self.render_title_bar(cx))
            .child(self.render_toolbar(now, cx))
            .child(self.render_audit_strip(&audit, now, cx))
            .child(body)
    }
}
