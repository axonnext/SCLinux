//! The native desktop shell owns the generated window, event loop, tray and prompts.
pub(crate) mod background;
pub(crate) mod instance;
pub(crate) mod placement;
pub(crate) mod prompts;
pub(crate) mod tray;

pub(crate) mod bindings {
    slint::include_modules!();
}

use slint::{ComponentHandle, Timer, TimerMode};
use std::time::Duration;

pub(crate) fn run_event_loop(
    window: &bindings::MainWindow,
    hidden: bool,
    mut update: impl FnMut(&bindings::MainWindow) + 'static,
) -> Result<(), String> {
    if !hidden {
        placement::show(window).map_err(|e| e.to_string())?;
    }
    let timer = Timer::default();
    let weak = window.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(80), move || {
        if let Some(window) = weak.upgrade() {
            update(&window);
        }
    });
    slint::run_event_loop_until_quit().map_err(|e| e.to_string())
}

/// An error that no window can show. The desktop has a notification for it.
pub(crate) fn show_error(error: &str) {
    eprintln!("{error}");
    tray::tell("SpaceClarity", error);
}
