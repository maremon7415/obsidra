//! Runs file operations and shows them.

use crate::actions::Action;
use crate::window::Window;
use obsidra_core::ops::Request;

pub const ACTIONS: &[Action] = &[];

/// The one way the interface changes files. Returns at once.
pub fn start(window: &Window, request: Request) {
    window.toast(&format!("Not built yet: {request:?}"));
}
