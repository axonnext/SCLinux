//! The program that SpaceClarity starts with the rights of an administrator,
//! once somebody has entered the password. It has no window, and ends with the
//! one that started it. What it can do is in `Core/administrator`.
#![allow(non_snake_case)]
#![allow(dead_code, unused_imports, reason = "most of this is for the window")]

mod Core;

fn main() {
    std::process::exit(Core::administrator::serve());
}
