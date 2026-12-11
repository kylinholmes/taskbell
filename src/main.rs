#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod db;
mod model;
mod runner;
mod schedule;
mod ui;
mod win_util;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIconImage, TrayIcon, TrayIconBuilder};

use crate::db::Database;
use crate::runner::TaskEngine;
use crate::ui::app_view::{TaskBellView, TrayController};

fn create_tray(paused: bool, force_quit: Arc<AtomicBool>) -> Option<(TrayIcon, TrayController)> {
    let (rgba, w, h) = win_util::build_tray_icon_rgba();
    let icon = TrayIconImage::from_rgba(rgba, w, h).ok()?;

    let show_item = MenuItem::new("显示 TaskBell", true, None);
    let pause_item = MenuItem::new(
        if paused {
            "恢复自动调度"
        } else {
            "暂停自动调度"
        },
        true,
        None,
    );
    let quit_item = MenuItem::new("退出 TaskBell", true, None);

    let menu = Menu::new();
    let _ = menu.append(&show_item);
    let _ = menu.append(&pause_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit_item);

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("TaskBell — Windows 定时任务调度")
        .with_icon(icon)
        .build()
        .ok()?;

    let controller = TrayController {
        show_id: show_item.id().clone(),
        pause_id: pause_item.id().clone(),
        quit_id: quit_item.id().clone(),
        pause_item,
        force_quit,
    };

    Some((tray, controller))
}

fn parse_db_arg() -> Option<std::path::PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--db" {
            return args.next().map(std::path::PathBuf::from);
        }
        if let Some(rest) = arg.strip_prefix("--db=") {
            return Some(std::path::PathBuf::from(rest));
        }
    }
    None
}

fn main() {
    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let custom_db = parse_db_arg();

    // Enforce single running instance for the default profile so tasks are never triggered twice
    let _instance_guard = if custom_db.is_none() {
        match win_util::acquire_single_instance() {
            Some(guard) => Some(guard),
            None => return,
        }
    } else {
        None
    };

    let db = match &custom_db {
        Some(path) => Database::open(path).expect("初始化 TaskBell 数据库失败"),
        None => Database::open_default().expect("初始化 TaskBell 数据库失败"),
    };
    let mut settings = db.load_settings().unwrap_or_default();
    settings.start_on_boot = win_util::is_start_on_boot();

    let engine = TaskEngine::new(db, settings.clone());
    engine.start_scheduler();

    let force_quit = Arc::new(AtomicBool::new(false));
    let engine_for_app = engine.clone();
    let force_quit_for_app = force_quit.clone();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let mode = if settings.dark_mode {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            Theme::change(mode, None, cx);

            // Build system tray icon on main thread so Windows message loop drives it
            let tray_pair = create_tray(settings.scheduler_paused, force_quit_for_app.clone());
            let (tray_guard, tray_ctrl) = match tray_pair {
                Some((icon, ctrl)) => (Some(icon), Some(ctrl)),
                None => (None, None),
            };
            // Keep tray icon alive for the entire process lifetime
            if let Some(icon) = tray_guard {
                std::mem::forget(icon);
            }

            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some("TaskBell".into());

            let bounds = Bounds::centered(None, size(px(1140.), px(740.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(860.), px(540.))),
                titlebar: Some(titlebar),
                ..TitleBar::window_options()
            };

            let engine_for_close = engine_for_app.clone();
            let force_quit_for_close = force_quit_for_app.clone();
            let has_tray = tray_ctrl.is_some();

            let _ = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("TaskBell");

                window.on_window_should_close(cx, move |_window, cx| {
                    if force_quit_for_close.load(Ordering::SeqCst) {
                        engine_for_close.shutdown();
                        return true;
                    }
                    let close_to_tray = engine_for_close.settings().close_to_tray;
                    if close_to_tray && has_tray {
                        win_util::hide_main_window();
                        false
                    } else {
                        engine_for_close.shutdown();
                        cx.quit();
                        true
                    }
                });

                cx.new(|cx| TaskBellView::new(engine_for_app.clone(), tray_ctrl, window, cx))
            })
            .expect("打开 TaskBell 主窗口失败");

            if start_minimized && settings.close_to_tray && has_tray {
                win_util::hide_main_window();
            }
        });
}
