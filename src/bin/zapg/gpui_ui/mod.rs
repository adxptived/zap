//! Adaptive GPUI frontend.

pub mod actions;
pub mod assets;
pub mod components;
mod controls;
pub mod hud;
pub mod notice;
pub mod theme;
pub mod views;
pub mod window;

use gpui::{prelude::*, App, Application};

use crate::app::ZapApp;
use assets::ZapAssets;
use theme::Theme;
use views::ZapRootView;

pub fn run(controller: ZapApp) -> bool {
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = opened.clone();
    Application::new()
        .with_assets(ZapAssets)
        .run(move |cx: &mut App| {
            actions::bind_keys(cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            if open_main(controller, cx) {
                signal.store(true, std::sync::atomic::Ordering::Release);
            } else {
                cx.quit();
            }
        });
    opened.load(std::sync::atomic::Ordering::Acquire)
}

fn open_main(controller: ZapApp, cx: &mut App) -> bool {
    let opts = window::window_options(cx);
    if let Err(err) = cx.open_window(opts, move |window, cx| {
        cx.set_global(Theme::from_appearance(window.appearance()));
        window
            .observe_window_appearance(|window, cx| {
                cx.set_global(Theme::from_appearance(window.appearance()));
                window.refresh();
            })
            .detach();
        window.activate_window();
        cx.new(|cx| ZapRootView::new(controller, window, cx))
    }) {
        eprintln!("Could not open Zap: {err}");
        return false;
    }
    cx.activate(true);
    true
}
