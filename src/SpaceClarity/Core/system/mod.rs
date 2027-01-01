//! What programs have added to the desktop: what starts with it, and the
//! entries in the menu that a right-click opens in the file manager.
//! Everything here can be turned off and on again. Nothing is ever deleted.
mod keyfile;
pub(crate) mod menus;
pub(crate) mod startup;

pub(crate) use keyfile::KeyFile;

use crate::Core::platform::desktop;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// The program of a command, if it is there.
fn program_at(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_owned());
    }
    desktop::find_program(name)
}

/// Run a small program of the desktop, and take down what it says.
fn ask(name: &str, args: &[&str]) -> io::Result<String> {
    let program = desktop::find_program(name).ok_or(io::ErrorKind::NotFound)?;
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C.UTF-8");
    crate::Core::catalog::old::finish(command, Duration::from_secs(20))
}
