//! Shows the window and hides it again. Where a window goes and that all of it
//! can be seen is up to the desktop, and on Wayland no program can even ask.
use crate::MainWindow::bindings::MainWindow;
use slint::{ComponentHandle, PlatformError};

pub(crate) fn show(window: &MainWindow) -> Result<(), PlatformError> {
    window.show()
}

pub(crate) fn hide(window: &MainWindow) -> Result<(), PlatformError> {
    window.hide()
}
