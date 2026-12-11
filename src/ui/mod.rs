pub mod app_view;
pub mod icons;
pub mod settings_dialog;
pub mod task_dialog;

use gpui_kit::component::*;
use gpui_kit::*;

#[derive(Clone, Copy)]
pub struct SemanticTone {
    pub bg: Hsla,
    pub fg: Hsla,
    pub border: Hsla,
    pub dot: Hsla,
}

pub fn tone_success(cx: &App) -> SemanticTone {
    if cx.theme().is_dark() {
        SemanticTone {
            bg: hsla(148.0 / 360.0, 0.55, 0.17, 0.85),
            fg: hsla(148.0 / 360.0, 0.72, 0.72, 1.0),
            border: hsla(148.0 / 360.0, 0.45, 0.30, 0.9),
            dot: hsla(148.0 / 360.0, 0.75, 0.54, 1.0),
        }
    } else {
        SemanticTone {
            bg: hsla(145.0 / 360.0, 0.65, 0.94, 1.0),
            fg: hsla(148.0 / 360.0, 0.75, 0.25, 1.0),
            border: hsla(146.0 / 360.0, 0.48, 0.80, 1.0),
            dot: hsla(148.0 / 360.0, 0.72, 0.40, 1.0),
        }
    }
}

pub fn tone_danger(cx: &App) -> SemanticTone {
    if cx.theme().is_dark() {
        SemanticTone {
            bg: hsla(355.0 / 360.0, 0.58, 0.20, 0.85),
            fg: hsla(355.0 / 360.0, 0.85, 0.76, 1.0),
            border: hsla(355.0 / 360.0, 0.50, 0.34, 0.9),
            dot: hsla(355.0 / 360.0, 0.82, 0.60, 1.0),
        }
    } else {
        SemanticTone {
            bg: hsla(355.0 / 360.0, 0.85, 0.95, 1.0),
            fg: hsla(352.0 / 360.0, 0.78, 0.36, 1.0),
            border: hsla(355.0 / 360.0, 0.72, 0.84, 1.0),
            dot: hsla(354.0 / 360.0, 0.80, 0.52, 1.0),
        }
    }
}

pub fn tone_warning(cx: &App) -> SemanticTone {
    if cx.theme().is_dark() {
        SemanticTone {
            bg: hsla(38.0 / 360.0, 0.58, 0.19, 0.85),
            fg: hsla(40.0 / 360.0, 0.90, 0.72, 1.0),
            border: hsla(38.0 / 360.0, 0.50, 0.34, 0.9),
            dot: hsla(40.0 / 360.0, 0.90, 0.56, 1.0),
        }
    } else {
        SemanticTone {
            bg: hsla(42.0 / 360.0, 0.92, 0.93, 1.0),
            fg: hsla(32.0 / 360.0, 0.85, 0.28, 1.0),
            border: hsla(38.0 / 360.0, 0.75, 0.78, 1.0),
            dot: hsla(38.0 / 360.0, 0.90, 0.46, 1.0),
        }
    }
}

pub fn tone_frozen(cx: &App) -> SemanticTone {
    if cx.theme().is_dark() {
        SemanticTone {
            bg: hsla(202.0 / 360.0, 0.55, 0.19, 0.85),
            fg: hsla(198.0 / 360.0, 0.85, 0.75, 1.0),
            border: hsla(200.0 / 360.0, 0.48, 0.33, 0.9),
            dot: hsla(198.0 / 360.0, 0.82, 0.58, 1.0),
        }
    } else {
        SemanticTone {
            bg: hsla(202.0 / 360.0, 0.82, 0.94, 1.0),
            fg: hsla(205.0 / 360.0, 0.80, 0.30, 1.0),
            border: hsla(202.0 / 360.0, 0.65, 0.80, 1.0),
            dot: hsla(202.0 / 360.0, 0.82, 0.48, 1.0),
        }
    }
}

pub fn tone_running(cx: &App) -> SemanticTone {
    if cx.theme().is_dark() {
        SemanticTone {
            bg: hsla(224.0 / 360.0, 0.62, 0.22, 0.85),
            fg: hsla(218.0 / 360.0, 0.90, 0.76, 1.0),
            border: hsla(222.0 / 360.0, 0.55, 0.36, 0.9),
            dot: hsla(218.0 / 360.0, 0.90, 0.60, 1.0),
        }
    } else {
        SemanticTone {
            bg: hsla(220.0 / 360.0, 0.88, 0.95, 1.0),
            fg: hsla(224.0 / 360.0, 0.78, 0.38, 1.0),
            border: hsla(220.0 / 360.0, 0.72, 0.82, 1.0),
            dot: hsla(222.0 / 360.0, 0.84, 0.52, 1.0),
        }
    }
}

pub fn tone_neutral(cx: &App) -> SemanticTone {
    let t = cx.theme();
    SemanticTone {
        bg: t.secondary,
        fg: t.muted_foreground,
        border: t.border,
        dot: t.muted_foreground,
    }
}

pub fn star_color(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        hsla(42.0 / 360.0, 0.92, 0.60, 1.0)
    } else {
        hsla(38.0 / 360.0, 0.92, 0.46, 1.0)
    }
}

pub fn status_pill(label: impl Into<SharedString>, tone: SemanticTone, icon: Option<Icon>) -> Div {
    let mut d = div()
        .h_flex()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(22.))
        .rounded_full()
        .border_1()
        .border_color(tone.border)
        .bg(tone.bg)
        .text_color(tone.fg)
        .text_xs()
        .font_medium()
        .whitespace_nowrap();

    if let Some(ic) = icon {
        d = d.child(ic.xsmall().text_color(tone.fg));
    } else {
        d = d.child(div().size(px(6.)).rounded_full().bg(tone.dot));
    }

    d.child(label.into())
}
