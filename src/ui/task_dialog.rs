use gpui_kit::component::button::*;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::model::{LaunchMode, ScheduleKind, TaskInput};
use crate::schedule::{
    MASK_FRI, MASK_MON, MASK_SAT, MASK_SUN, MASK_THU, MASK_TUE, MASK_WED, normalize_hms,
    preview_next_run_text, validate_task_input,
};
use crate::ui::icons;

pub struct TaskFormView {
    name_input: Entity<InputState>,
    program_input: Entity<InputState>,
    args_input: Entity<InputState>,
    working_dir_input: Entity<InputState>,
    time_input: Entity<InputState>,
    cron_input: Entity<InputState>,
    timeout_input: Entity<InputState>,
    remark_input: Entity<InputState>,

    launch_mode: LaunchMode,
    schedule_kind: ScheduleKind,
    schedule_weekdays: u8,
    prevent_overlap: bool,
    marked: bool,
    frozen: bool,

    preview_text: Result<String, String>,
    error_message: Option<String>,
    _subs: Vec<Subscription>,
}

impl TaskFormView {
    pub fn new(
        initial: TaskInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如：盘后数据清理 / QMT 客户端启动")
                .default_value(initial.name.clone())
        });
        let program_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(r"例如：D:\scripts\cleanup.py 或 C:\App\client.exe")
                .default_value(initial.program.clone())
        });
        let args_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("可选，如：--fast --env prod")
                .default_value(initial.args.clone())
        });
        let working_dir_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空默认使用程序所在目录")
                .default_value(initial.working_dir.clone())
        });
        let time_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("HH:MM:SS，如 09:05:30")
                .default_value(initial.schedule_time.clone())
        });
        let cron_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("6位 Cron（秒 分 时 日 月 周），如 0 */30 * * * *")
                .default_value(if initial.cron_expr.is_empty() {
                    "0 0 9 * * MON-FRI".to_string()
                } else {
                    initial.cron_expr.clone()
                })
        });
        let timeout_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空不限制")
                .default_value(
                    initial
                        .timeout_secs
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                )
        });
        let remark_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("可选备注说明")
                .default_value(initial.remark.clone())
        });

        let sub1 = cx.subscribe(&time_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh_preview(cx);
                cx.notify();
            }
        });
        let sub2 = cx.subscribe(&cron_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh_preview(cx);
                cx.notify();
            }
        });

        let mut view = Self {
            name_input,
            program_input,
            args_input,
            working_dir_input,
            time_input,
            cron_input,
            timeout_input,
            remark_input,
            launch_mode: initial.launch_mode,
            schedule_kind: initial.schedule_kind,
            schedule_weekdays: initial.schedule_weekdays,
            prevent_overlap: initial.prevent_overlap,
            marked: initial.marked,
            frozen: initial.frozen,
            preview_text: Ok(String::new()),
            error_message: None,
            _subs: vec![sub1, sub2],
        };
        view.refresh_preview(cx);
        view
    }

    fn refresh_preview(&mut self, cx: &App) {
        let time_val = self.time_input.read(cx).value().to_string();
        let cron_val = self.cron_input.read(cx).value().to_string();
        self.preview_text = preview_next_run_text(
            self.schedule_kind,
            &time_val,
            self.schedule_weekdays,
            &cron_val,
        )
        .map_err(|e| e.to_string());
    }

    pub fn collect_and_validate(&mut self, cx: &App) -> Result<TaskInput, String> {
        let timeout_str = self.timeout_input.read(cx).value().trim().to_string();
        let timeout_secs = if timeout_str.is_empty() || self.launch_mode == LaunchMode::GuiApp {
            None
        } else {
            match timeout_str.parse::<u64>() {
                Ok(v) if v > 0 => Some(v),
                _ => {
                    let msg = "超时时间请填写正整数（秒），或留空表示不限制".to_string();
                    self.error_message = Some(msg.clone());
                    return Err(msg);
                }
            }
        };

        let raw_time = self.time_input.read(cx).value().trim().to_string();
        let normalized_time = if self.schedule_kind == ScheduleKind::Cron {
            if raw_time.is_empty() {
                "09:00:00".to_string()
            } else {
                raw_time
            }
        } else {
            match normalize_hms(&raw_time) {
                Ok(t) => t,
                Err(e) => {
                    let msg = e.to_string();
                    self.error_message = Some(msg.clone());
                    return Err(msg);
                }
            }
        };

        let input = TaskInput {
            name: self.name_input.read(cx).value().to_string(),
            launch_mode: self.launch_mode,
            program: self.program_input.read(cx).value().to_string(),
            args: self.args_input.read(cx).value().to_string(),
            working_dir: self.working_dir_input.read(cx).value().to_string(),
            schedule_kind: self.schedule_kind,
            schedule_time: normalized_time,
            schedule_weekdays: self.schedule_weekdays,
            cron_expr: self.cron_input.read(cx).value().trim().to_string(),
            timeout_secs,
            prevent_overlap: self.prevent_overlap,
            marked: self.marked,
            frozen: self.frozen,
            remark: self.remark_input.read(cx).value().to_string(),
        };

        if let Err(e) = validate_task_input(&input) {
            let msg = e.to_string();
            self.error_message = Some(msg.clone());
            return Err(msg);
        }

        self.error_message = None;
        Ok(input)
    }

    fn browse_program(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let program_input = self.program_input.clone();
        let name_input = self.name_input.clone();
        let current = program_input.read(cx).value().to_string();

        cx.spawn_in(window, async move |_, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new().set_title("选择程序或脚本");
                    if let Some(parent) = std::path::Path::new(&current).parent() {
                        if parent.exists() {
                            dialog = dialog.set_directory(parent);
                        }
                    }
                    dialog
                        .add_filter(
                            "可执行文件与脚本",
                            &["exe", "bat", "cmd", "ps1", "py", "pyw", "lnk"],
                        )
                        .add_filter("所有文件", &["*"])
                        .pick_file()
                })
                .await;

            if let Some(path) = picked {
                let path_str = path.to_string_lossy().to_string();
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let _ = cx.update(|window, cx| {
                    program_input.update(cx, |state, cx| {
                        state.set_value(path_str, window, cx);
                    });
                    let cur_name = name_input.read(cx).value().trim().to_string();
                    if cur_name.is_empty() && !stem.is_empty() {
                        name_input.update(cx, |state, cx| {
                            state.set_value(stem, window, cx);
                        });
                    }
                });
            }
        })
        .detach();
    }

    fn browse_working_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir_input = self.working_dir_input.clone();
        let current = dir_input.read(cx).value().to_string();

        cx.spawn_in(window, async move |_, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new().set_title("选择工作目录");
                    if !current.is_empty() && std::path::Path::new(&current).exists() {
                        dialog = dialog.set_directory(&current);
                    }
                    dialog.pick_folder()
                })
                .await;

            if let Some(path) = picked {
                let path_str = path.to_string_lossy().to_string();
                let _ = cx.update(|window, cx| {
                    dir_input.update(cx, |state, cx| {
                        state.set_value(path_str, window, cx);
                    });
                });
            }
        })
        .detach();
    }

    fn form_row(label: &'static str, content: impl IntoElement, cx: &App) -> Div {
        div()
            .h_flex()
            .items_center()
            .gap_3()
            .w_full()
            .child(
                div()
                    .w(px(78.))
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .child(div().flex_1().min_w_0().child(content))
    }

    fn segment_btn(
        id: &'static str,
        label: &'static str,
        active: bool,
        icon: Option<Icon>,
        cx: &App,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let mut el = div()
            .id(id)
            .h_flex()
            .items_center()
            .gap_1p5()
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
        } else {
            el = el
                .bg(theme.secondary)
                .border_color(theme.border)
                .text_color(theme.foreground)
                .hover(|s| s.bg(theme.accent));
        }

        if let Some(ic) = icon {
            el = el.child(ic.xsmall());
        }
        el.child(label)
    }
}

impl Render for TaskFormView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_cron = self.schedule_kind == ScheduleKind::Cron;
        let is_script = self.launch_mode == LaunchMode::Script;

        let weekday_defs = [
            ("wd-mon", "一", MASK_MON),
            ("wd-tue", "二", MASK_TUE),
            ("wd-wed", "三", MASK_WED),
            ("wd-thu", "四", MASK_THU),
            ("wd-fri", "五", MASK_FRI),
            ("wd-sat", "六", MASK_SAT),
            ("wd-sun", "日", MASK_SUN),
        ];

        let cron_presets = [
            ("cp-5m", "每5分钟", "0 */5 * * * *"),
            ("cp-1h", "每小时", "0 0 * * * *"),
            ("cp-wd9", "工作日 09:00", "0 0 9 * * MON-FRI"),
        ];

        div()
            .v_flex()
            .gap_3()
            .w_full()
            .when_some(self.error_message.clone(), |this, err| {
                let danger = crate::ui::tone_danger(cx);
                this.child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(danger.border)
                        .bg(danger.bg)
                        .text_color(danger.fg)
                        .text_xs()
                        .child(Icon::new(IconName::TriangleAlert).small())
                        .child(err),
                )
            })
            // 1. Task name
            .child(Self::form_row(
                "任务名称",
                Input::new(&self.name_input).small(),
                cx,
            ))
            // 2. Launch mode
            .child(Self::form_row(
                "启动模式",
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Self::segment_btn(
                            "mode-script",
                            "后台脚本（无黑框 · 抓 stderr）",
                            is_script,
                            Some(Icon::new(IconName::SquareTerminal)),
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.launch_mode = LaunchMode::Script;
                            cx.notify();
                        })),
                    )
                    .child(
                        Self::segment_btn(
                            "mode-gui",
                            "GUI 应用（弹窗 · 独立运行）",
                            !is_script,
                            Some(icons::app_window()),
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.launch_mode = LaunchMode::GuiApp;
                            cx.notify();
                        })),
                    ),
                cx,
            ))
            // 3. Program path + Browse
            .child(Self::form_row(
                "程序 / 脚本",
                div()
                    .h_flex()
                    .gap_2()
                    .w_full()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.program_input).small()))
                    .child(
                        Button::new("browse-program")
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .label("浏览")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.browse_program(window, cx);
                            })),
                    ),
                cx,
            ))
            // 4. Arguments
            .child(Self::form_row(
                "启动参数",
                Input::new(&self.args_input).small(),
                cx,
            ))
            // 5. Working directory
            .child(Self::form_row(
                "工作目录",
                div()
                    .h_flex()
                    .gap_2()
                    .w_full()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.working_dir_input).small()))
                    .child(
                        Button::new("browse-workdir")
                            .small()
                            .outline()
                            .icon(IconName::Folder)
                            .label("目录")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.browse_working_dir(window, cx);
                            })),
                    ),
                cx,
            ))
            // Divider
            .child(div().h(px(1.)).w_full().bg(theme.border).my_1())
            // 6. Schedule type
            .child(Self::form_row(
                "触发方式",
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Self::segment_btn("sched-simple", "常用定时", !is_cron, Some(icons::clock()), cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.schedule_kind == ScheduleKind::Cron {
                                    this.schedule_kind = ScheduleKind::Workdays;
                                    this.refresh_preview(cx);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Self::segment_btn(
                            "sched-cron",
                            "6 位 Cron 表达式",
                            is_cron,
                            Some(Icon::new(IconName::Calendar)),
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.schedule_kind = ScheduleKind::Cron;
                            this.refresh_preview(cx);
                            cx.notify();
                        })),
                    ),
                cx,
            ))
            // 7. Schedule details
            .when(!is_cron, |this| {
                this.child(Self::form_row(
                    "重复周期",
                    div()
                        .v_flex()
                        .gap_2()
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Self::segment_btn(
                                        "cyc-daily",
                                        "每天",
                                        self.schedule_kind == ScheduleKind::Daily,
                                        None,
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.schedule_kind = ScheduleKind::Daily;
                                        this.refresh_preview(cx);
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Self::segment_btn(
                                        "cyc-workdays",
                                        "工作日 (一~五)",
                                        self.schedule_kind == ScheduleKind::Workdays,
                                        None,
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.schedule_kind = ScheduleKind::Workdays;
                                        this.refresh_preview(cx);
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Self::segment_btn(
                                        "cyc-weekdays",
                                        "指定星期",
                                        self.schedule_kind == ScheduleKind::Weekdays,
                                        None,
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.schedule_kind = ScheduleKind::Weekdays;
                                        this.refresh_preview(cx);
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    div()
                                        .ml_2()
                                        .w(px(124.))
                                        .child(Input::new(&self.time_input).small()),
                                ),
                        )
                        .when(self.schedule_kind == ScheduleKind::Weekdays, |d| {
                            d.child(div().h_flex().gap_1p5().children(weekday_defs.into_iter().map(
                                |(id, label, bit)| {
                                    let on = (self.schedule_weekdays & bit) != 0;
                                    Self::segment_btn(id, label, on, None, cx).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.schedule_weekdays ^= bit;
                                            this.refresh_preview(cx);
                                            cx.notify();
                                        },
                                    ))
                                },
                            )))
                        }),
                    cx,
                ))
            })
            .when(is_cron, |this| {
                this.child(Self::form_row(
                    "Cron 规则",
                    div()
                        .v_flex()
                        .gap_1p5()
                        .child(Input::new(&self.cron_input).small())
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("常用预设:"),
                                )
                                .children(cron_presets.into_iter().map(|(id, label, expr)| {
                                    div()
                                        .id(id)
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.secondary)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.accent))
                                        .child(label)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.cron_input.update(cx, |s, cx| {
                                                s.set_value(expr.to_string(), window, cx);
                                            });
                                            this.refresh_preview(cx);
                                            cx.notify();
                                        }))
                                })),
                        ),
                    cx,
                ))
            })
            // Live next-run preview
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .pl(px(90.))
                    .text_xs()
                    .map(|el| match &self.preview_text {
                        Ok(txt) => el
                            .text_color(theme.muted_foreground)
                            .child(icons::clock().xsmall())
                            .child(format!("下次预计触发: {txt}")),
                        Err(err) => el
                            .text_color(crate::ui::tone_danger(cx).fg)
                            .child(Icon::new(IconName::CircleAlert).xsmall())
                            .child(err.clone()),
                    }),
            )
            .child(div().h(px(1.)).w_full().bg(theme.border).my_1())
            // 8. Timeout + Remark
            .when(is_script, |this| {
                this.child(Self::form_row(
                    "超时强杀",
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(120.)).child(Input::new(&self.timeout_input).small()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("秒（超时自动终止进程树，留空则不限制）"),
                        ),
                    cx,
                ))
            })
            .child(Self::form_row(
                "备注说明",
                Input::new(&self.remark_input).small(),
                cx,
            ))
            // 9. Option toggles
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_5()
                    .pl(px(90.))
                    .pt_1()
                    .child(
                        Checkbox::new("opt-marked")
                            .label("重点标记（纳入顶部巡检）")
                            .checked(self.marked)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.marked = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("opt-overlap")
                            .label("防重叠执行")
                            .checked(self.prevent_overlap)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.prevent_overlap = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("opt-frozen")
                            .label("暂先冻结")
                            .checked(self.frozen)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.frozen = *checked;
                                cx.notify();
                            })),
                    ),
            )
    }
}
