//! Working with programs the editor can hand files to.
//!
//! This capability covers the platform-specific half of external launchers:
//! where a command resolves, which paths are startable programs, how a program
//! or application bundle is started, and where its desktop icon comes from.
//! The editor keeps the product tables (which editors it knows about), the
//! settings store, and the UI cache around these calls.

mod icons;
mod installer;
mod launch;
mod search;

pub use icons::icon_bytes;
pub use installer::{MountedImage, copy_application, verify_application};
pub use launch::{open_app_bundle, open_app_bundle_with_args, open_default, spawn_program};
pub use search::{SearchPaths, is_app_bundle, is_desktop_launcher, is_program_path};
