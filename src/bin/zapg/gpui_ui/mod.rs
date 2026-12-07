//! Stealth Mono GPUI frontend.

pub mod actions;
pub mod assets;
pub mod components;
pub mod theme;
pub mod views;
pub mod window;

use gpui::{prelude::*, App, Application};

use crate::app::ZapApp;
use assets::ZapAssets;
use theme::Theme;
use views::ZapRootView;

pub fn run(controller: ZapApp) {
    Application::new()
        .with_assets(ZapAssets)
        .run(move |cx: &mut App| {
            cx.set_global(Theme::default());
            actions::bind_keys(cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let opts = window::window_options(cx);
            if let Err(err) = cx.open_window(opts, move |window, cx| {
                cx.new(|cx| ZapRootView::new(controller, window, cx))
            }) {
                eprintln!("Could not open Zap: {err}");
                cx.quit();
            }
            cx.activate(true);
        });
}
