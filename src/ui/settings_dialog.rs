use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::model::AppSettings;
use crate::runner::TaskEngine;
use crate::ui::icons;
use crate::win_util;

pub struct SettingsView {
    engine: TaskEngine,
    settings: AppSettings,
    retention_days_input: Entity<InputState>,
    max_rows_input: Entity<InputState>,
    status_hint: Option<String>,
}

impl SettingsView {
    pub fn new(engine: TaskEngine, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut settings = engine.settings();
        // Keep start_on_boot synchronized with actual Windows registry state
        settings.start_on_boot = win_util::is_start_on_boot();

        let retention_days_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("30")
                .default_value(settings.log_retention_days.to_string())
        });
        let max_rows_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("5000")
                .default_value(settings.log_max_rows.to_string())
        });

        Self {
            engine,
            settings,
            retention_days_input,
            max_rows_input,
            status_hint: None,
        }
    }

    pub fn save_and_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let days: u32 = self
            .retention_days_input
            .read(cx)
            .value()
            .trim()
            .parse()
            .map_err(|_| "日志保留天数请填写非负整数".to_string())?;
        let max_rows: u32 = self
            .max_rows_input
            .read(cx)
            .value()
            .trim()
            .parse()
            .map_err(|_| "最大保留条数请填写非负整数".to_string())?;

        self.settings.log_retention_days = days;
        self.settings.log_max_rows = max_rows;

        if let Err(e) = win_util::set_start_on_boot(self.settings.start_on_boot) {
            return Err(format!("开机自启写入失败: {e}"));
        }

        if let Err(e) = self.engine.db().save_settings(&self.settings) {
            return Err(format!("保存设置失败: {e}"));
        }
        self.engine.update_settings(self.settings.clone());

        let mode = if self.settings.dark_mode {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        Ok(())
    }

    fn export_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.engine.db().clone();
        let view = cx.entity().clone();
        cx.spawn_in(window, async move |_, cx| {
            let json = match db.export_tasks_json() {
                Ok(j) => j,
                Err(e) => {
                    let _ = cx.update(|window, cx| {
                        window.push_notification(Notification::error(format!("导出失败: {e}")), cx);
                    });
                    return;
                }
            };
            let path = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("导出 TaskBell 任务配置")
                        .set_file_name("taskbell_tasks.json")
                        .add_filter("JSON 配置文件", &["json"])
                        .save_file()
                })
                .await;

            if let Some(p) = path {
                let res = std::fs::write(&p, json);
                let _ = cx.update(|window, cx| match res {
                    Ok(_) => {
                        let msg = format!("已导出至 {}", p.display());
                        view.update(cx, |this, cx| {
                            this.status_hint = Some(msg.clone());
                            cx.notify();
                        });
                        window.push_notification(Notification::success(msg), cx);
                    }
                    Err(e) => {
                        window.push_notification(Notification::error(format!("写入文件失败: {e}")), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn import_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let view = cx.entity().clone();
        cx.spawn_in(window, async move |_, cx| {
            let path = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("导入 TaskBell 任务配置")
                        .add_filter("JSON 配置文件", &["json"])
                        .pick_file()
                })
                .await;

            if let Some(p) = path {
                let res = std::fs::read_to_string(&p)
                    .map_err(anyhow::Error::from)
                    .and_then(|raw| engine.db().import_tasks_json(&raw));
                let _ = cx.update(|window, cx| match res {
                    Ok(count) => {
                        engine.notify_changed();
                        let msg = format!("成功导入 {count} 个任务");
                        view.update(cx, |this, cx| {
                            this.status_hint = Some(msg.clone());
                            cx.notify();
                        });
                        window.push_notification(Notification::success(msg), cx);
                    }
                    Err(e) => {
                        window.push_notification(Notification::error(format!("导入失败: {e}")), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn prune_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let days: u32 = self
            .retention_days_input
            .read(cx)
            .value()
            .trim()
            .parse()
            .unwrap_or(self.settings.log_retention_days);
        let max_rows: u32 = self
            .max_rows_input
            .read(cx)
            .value()
            .trim()
            .parse()
            .unwrap_or(self.settings.log_max_rows);
        match self.engine.db().prune_logs(days, max_rows) {
            Ok(n) => {
                self.engine.notify_changed();
                let msg = format!("已清理 {n} 条过期日志");
                self.status_hint = Some(msg.clone());
                window.push_notification(Notification::info(msg), cx);
                cx.notify();
            }
            Err(e) => {
                window.push_notification(Notification::error(format!("清理失败: {e}")), cx);
            }
        }
    }

    fn setting_row(
        title: &'static str,
        desc: &'static str,
        control: impl IntoElement,
        cx: &App,
    ) -> Div {
        let theme = cx.theme();
        div()
            .h_flex()
            .items_center()
            .justify_between()
            .gap_4()
            .py_1p5()
            .child(
                div()
                    .v_flex()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().text_color(theme.foreground).child(title))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(desc)),
            )
            .child(control)
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let db_path = self.engine.db().path().display().to_string();

        div()
            .v_flex()
            .gap_3()
            .w_full()
            .child(Self::setting_row(
                "深色模式",
                "在浅色与深色桌面外观间切换",
                Switch::new("set-dark-mode")
                    .checked(self.settings.dark_mode)
                    .on_change(cx.listener(|this, checked: &bool, window, cx| {
                        this.settings.dark_mode = *checked;
                        let mode = if *checked {
                            ThemeMode::Dark
                        } else {
                            ThemeMode::Light
                        };
                        Theme::change(mode, Some(window), cx);
                        cx.notify();
                    })),
                cx,
            ))
            .child(Self::setting_row(
                "关闭窗口时最小化到托盘",
                "点击右上角关闭按钮后在托盘驻留后台，不中断定时调度",
                Switch::new("set-close-tray")
                    .checked(self.settings.close_to_tray)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.settings.close_to_tray = *checked;
                        cx.notify();
                    })),
                cx,
            ))
            .child(Self::setting_row(
                "Windows 开机自启",
                "登录 Windows 时自动静默启动并驻留系统托盘（无需管理员权限）",
                Switch::new("set-boot")
                    .checked(self.settings.start_on_boot)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.settings.start_on_boot = *checked;
                        cx.notify();
                    })),
                cx,
            ))
            .child(Self::setting_row(
                "巡检包含漏跑检测",
                "除上次运行失败外，也提醒未冻结的重点任务是否错过了上次计划时间",
                Switch::new("set-missed")
                    .checked(self.settings.check_missed_runs)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.settings.check_missed_runs = *checked;
                        cx.notify();
                    })),
                cx,
            ))
            .child(div().h(px(1.)).w_full().bg(theme.border))
            // Log retention
            .child(
                div()
                    .v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("日志自动清理"),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("保留最近")
                                    .child(div().w(px(68.)).child(Input::new(&self.retention_days_input).small()))
                                    .child("天"),
                            )
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("上限")
                                    .child(div().w(px(82.)).child(Input::new(&self.max_rows_input).small()))
                                    .child("条"),
                            )
                            .child(
                                Button::new("btn-prune")
                                    .small()
                                    .outline()
                                    .label("立即清理")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.prune_now(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(div().h(px(1.)).w_full().bg(theme.border))
            // Import / Export + DB location
            .child(
                div()
                    .v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("配置备份与数据目录"),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("btn-export")
                                    .small()
                                    .outline()
                                    .icon(icons::download())
                                    .label("导出任务 JSON")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.export_json(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("btn-import")
                                    .small()
                                    .outline()
                                    .icon(icons::upload())
                                    .label("导入任务 JSON")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_json(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("btn-open-db-dir")
                                    .small()
                                    .ghost()
                                    .icon(IconName::FolderOpen)
                                    .label("打开数据目录")
                                    .on_click({
                                        let p = db_path.clone();
                                        move |_, _, _| {
                                            win_util::open_path_in_explorer(&p);
                                        }
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("数据库: {db_path}")),
                    ),
            )
            .when_some(self.status_hint.clone(), |this, hint| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(crate::ui::tone_success(cx).fg)
                        .child(hint),
                )
            })
    }
}
