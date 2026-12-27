//! Desktop platform adapters for the Kairos editor.
//!
//! Every module is a capability the editor needs from the desktop, not a
//! mirror of an operating system API:
//!
//! * [`branding`] gives the app its Dock / taskbar identity;
//! * [`cursor`] carries egui's cursor icon onto the window;
//! * [`drag_out`] hands files to another application's drop target;
//! * [`screen_picker`] samples desktop pixels with a native loupe;
//! * [`external_apps`] finds, validates, launches and extracts icons from
//!   programs the user can hand files to;
//! * [`shell`] reveals a path in the desktop file manager.
//!
//! Callers use the same cross-platform interface everywhere. The native
//! libraries (`windows-sys`, `objc2`, `x11rb`) and their `unsafe` blocks stay
//! inside the platform adapters of each module.

pub mod branding;
pub mod cursor;
pub mod drag_out;
pub mod external_apps;
pub mod screen_picker;
pub mod shell;
