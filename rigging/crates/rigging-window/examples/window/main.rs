//! One program for the Mac, the iPad and the iPhone: a window with a line of
//! text to write in, a mark under each finger or the pointer, and what
//! happened last. On the Mac it also has menus, popups and more windows.
//!
//!     cargo run -p rigging-window --example window
//!     rigging/crates/rigging-window/examples/window/ipad.sh

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod demo;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod draw;
#[cfg(target_os = "macos")]
mod drive;
#[cfg(target_os = "ios")]
#[path = "drive_pad.rs"]
mod drive;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod field;

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--drive") {
        #[cfg(target_os = "macos")]
        return drive::drive(std::env::args().nth(2));
        #[cfg(target_os = "ios")]
        return drive::drive();
    }
    rigging_window::run(rigging_window::Options::default(), demo::Demo::new)
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn main() {
    println!("there is no layer for this platform yet");
}
