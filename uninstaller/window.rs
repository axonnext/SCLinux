//! The window of the uninstaller, with its texts and colours. SpaceClarity's own
//! tests include this file, so that they aren't run a second time here.
include!(concat!(env!("OUT_DIR"), "/uninstaller.rs"));

use crate::Core::{
    localise::{self, t},
    storage,
};
use slint::{ComponentHandle, LogicalSize, ModelRc, SharedString, VecModel};

/// The texts, the colours and the height of the window.
pub(super) fn prepare(window: &UninstallWindow, dark: bool) {
    let ui = window.global::<Ui>();
    ui.on_translate(|text| t(&text).into());
    ui.on_language_font(|| localise::font().into());
    ui.invoke_apply_theme(dark.into());
    ui.set_revision(1);
    let weak = window.as_weak();
    window.on_leave(move || {
        if let Some(window) = weak.upgrade() {
            let _ = window.hide();
        }
    });
    window.set_folders(folders());
    // As high as its content, when it asks for that.
    let weak = window.as_weak();
    window.on_ask_for_height(move || {
        if let Some(content) = weak.upgrade() {
            let window = content.window();
            let width = window.size().to_logical(window.scale_factor()).width;
            window.set_size(LogicalSize::new(width, content.get_content_height().ceil()));
        }
    });
}

fn folders() -> ModelRc<SharedString> {
    let all: Vec<SharedString> = storage::account_folders()
        .iter()
        .map(|folder| folder.display().to_string().into())
        .collect();
    ModelRc::new(VecModel::from(all))
}

/// Why SpaceClarity is still there.
pub(super) fn still_there(reason: &str) -> String {
    format!("{} {reason}", t("SpaceClarity was not removed."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core::apps::Kept;
    use slint::{
        PhysicalSize, PlatformError, Rgb8Pixel,
        platform::{
            Platform, WindowAdapter, set_platform,
            software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
            update_timers_and_animations,
        },
    };
    use std::{
        env,
        process::Command,
        rc::Rc,
        thread,
        time::{Duration, Instant},
    };

    /// A desktop that never changes the size of a window by itself.
    struct Offscreen(Rc<MinimalSoftwareWindow>);

    impl Platform for Offscreen {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// The language belongs to the whole program. This goes through all of them,
    /// so it is in a program of its own, away from the other tests.
    #[test]
    fn every_language_and_message_has_room_in_the_window() {
        const CHILD: &str = "SPACECLARITY_TEST_LANGUAGES";
        if env::var_os(CHILD).is_none() {
            let name = "uninstaller::tests::every_language_and_message_has_room_in_the_window";
            let output = Command::new(env::current_exe().unwrap())
                .args(["--exact", name])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&output.stdout);
            let passed = output.status.success() && log.contains("1 passed");
            assert!(passed, "{log}");
            return;
        }
        let offscreen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        set_platform(Box::new(Offscreen(offscreen.clone()))).unwrap();
        let window = UninstallWindow::new().unwrap();
        prepare(&window, false);
        window.show().unwrap();
        // Draws the window, which lays it out, and waits for it to ask.
        let settled = || {
            let start = Instant::now();
            loop {
                offscreen.draw_if_needed(|renderer| {
                    let size = window.window().size();
                    let pixels = (size.width * size.height) as usize;
                    let mut picture = vec![Rgb8Pixel::default(); pixels];
                    renderer.render(&mut picture, size.width as usize);
                });
                update_timers_and_animations();
                if start.elapsed() > Duration::from_millis(450) {
                    break window.window().size();
                }
                thread::sleep(Duration::from_millis(10));
            }
        };
        let needed = || window.get_content_height().ceil() as u32;
        for (code, _) in localise::menu() {
            localise::set_language(&code);
            window
                .global::<Ui>()
                .set_revision(window.global::<Ui>().get_revision() + 1);
            window.set_problem(Default::default());
            window.window().set_size(PhysicalSize::new(560, 100));
            let before = settled();
            assert_eq!(before, PhysicalSize::new(560, needed()), "{code}");
            assert!((250..600).contains(&before.height), "{code} {before:?}");
            window.set_problem(still_there(&t(Kept::Needed.reason())).into());
            let after = settled();
            assert!(after.height > before.height, "{code} {before:?} {after:?}");
            assert_eq!(after, PhysicalSize::new(560, needed()), "{code}");
        }
    }
}
