// SPDX-License-Identifier: GPL-3.0-only
//! Uninstall SpaceClarity: a program of its own, which the packages add to the
//! applications menu beside SpaceClarity. It has the package removed, and
//! leaves what SpaceClarity keeps for each account.
#![allow(non_snake_case)]
#![allow(
    dead_code,
    unused_imports,
    reason = "most of this is for SpaceClarity's own window"
)]

#[path = "../src/SpaceClarity/Core/mod.rs"]
mod Core;
#[path = "../src/SpaceClarity/MainWindow/instance.rs"]
mod instance;
mod window;

use Core::{
    apps::{self, Removal},
    localise::{self, t},
    platform::startup,
    storage,
};
use slint::{CloseRequestResponse, ComponentHandle, PlatformError};
use std::{path::Path, thread};
use window::{Step, UninstallWindow, still_there};

/// Its entry in the applications menu has the same name.
const APP_ID: &str = "io.github.axonnext.SpaceClarity.Uninstall";
/// What the packages call SpaceClarity, and where they put it.
const PACKAGE: &str = "spaceclarity";
const PROGRAM: &str = "/usr/bin/spaceclarity";

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), PlatformError> {
    let (theme, language) = storage::saved_display();
    localise::set_language(&language);
    let window = UninstallWindow::new()?;
    slint::set_xdg_app_id(APP_ID)?;
    window::prepare(&window, theme == "dark");
    let weak = window.as_weak();
    window.on_uninstall(move || {
        if let Some(window) = weak.upgrade() {
            uninstall(&window);
        }
    });
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        let busy = weak
            .upgrade()
            .is_some_and(|window| window.get_step() == Step::Remove);
        if busy {
            CloseRequestResponse::KeepWindowShown
        } else {
            CloseRequestResponse::HideWindow
        }
    });
    window.run()
}

fn uninstall(window: &UninstallWindow) {
    // As long as this is held, nobody starts SpaceClarity.
    let held = match instance::enter_for(Path::new(PROGRAM)) {
        Ok(Some(held)) => held,
        Ok(None) => {
            return window.set_problem(t("SpaceClarity is open. Close it first.").into());
        }
        Err(error) => return window.set_problem(still_there(&error.to_string()).into()),
    };
    window.set_problem(Default::default());
    window.set_step(Step::Remove);
    let weak = window.as_weak();
    thread::spawn(move || {
        let outcome = remove();
        drop(held);
        let _ = weak.upgrade_in_event_loop(move |window| match outcome {
            Ok(()) => window.set_step(Step::Done),
            Err(problem) => {
                window.set_problem(problem.into());
                window.set_step(Step::Ask);
            }
        });
    });
}

fn remove() -> Result<(), String> {
    let package = Removal::Package(PACKAGE.into());
    if apps::gone(&package) {
        return Err(t(
            "SpaceClarity is not installed as a package on this computer.",
        ));
    }
    match apps::uninstall(&package) {
        Ok(()) => {
            // Nothing is left that it could open.
            let _ = startup::forget(PROGRAM);
            Ok(())
        }
        Err(kept) => Err(still_there(&t(kept.reason()))),
    }
}
