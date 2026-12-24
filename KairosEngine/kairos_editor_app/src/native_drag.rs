//! The Project panel's drag-out: hand dragged project entries to the OS.
//!
//! egui only knows a drag inside this window — when the pointer leaves, its
//! `hover_pos` goes away and the gesture can end no further than the window
//! edge. To drop a `.glb` on Blender (or a file on Finder, ...) the host has to
//! start a native drag session instead. [`start`] is that call: the panel asks
//! for it through [`ProjectEffect::DragOut`], the app's effect executor runs it
//! on the event-loop thread.
//!
//! The [`drag`] crate carries the platform code for macOS (an
//! `NSDraggingSession`) and Windows (`DoDragDrop`). Both run their own modal
//! loop until the drop is accepted or cancelled, so this call blocks and only
//! returns once the OS gesture is over; the app then has to give egui the
//! mouse-up it never saw (the host layer does that through the pointer release
//! the effect executor requests). Linux has no usable backend for a winit
//! window (the crate needs a GTK window), so [`start`] is a stub there: the
//! gesture still ends in-window, with the failure the executor shows.
//!
//! [`ProjectEffect::DragOut`]: kairos_editor_core::ProjectEffect::DragOut

use std::path::{Path, PathBuf};

use winit::window::Window;

/// Start an OS drag with `files` (absolute project paths), using `window` as
/// the drag source. `preview_icon` is the icon the panel drew for the payload:
/// the image that follows the cursor. Without one (or when the file cannot be
/// read) the app icon stands in. `Ok(())` means the session ran to its end; a
/// drop target and a cancelled drag are both that. `Err` is a session that
/// could not start.
pub(crate) fn start(
    window: &Window,
    files: &[PathBuf],
    preview_icon: Option<&Path>,
) -> Result<(), String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let preview = preview_image(preview_icon).ok_or_else(|| {
            format!(
                "the drag preview image {} could not be read",
                crate::paths::PATH_ENGINE_ICON
            )
        })?;
        let entries = files.len();
        kairos_log::info!(
            target: "kairos_editor",
            "project drag-out: starting a native drag for {entries} entries"
        );
        drag::start_drag(
            window,
            drag::DragItem::Files(files.to_vec()),
            preview,
            move |result, _position| {
                kairos_log::info!(
                    target: "kairos_editor",
                    "project drag-out: {result:?} for {entries} entries"
                );
            },
            // Copy, not move: the drop target gets the files without removing
            // them from the project. Blender's import is a read, Finder copies.
            drag::Options::default(),
        )
        .map_err(|error| error.to_string())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, files, preview_icon);
        Err(String::from(
            "dragging files out of the editor is not supported on this platform yet",
        ))
    }
}

/// The image that follows the cursor during the drag.
///
/// The Project panel passes the icon file its row draws for the dragged entry
/// (a type icon, or the folder icon); the file is a ready-made 64 px image, so
/// the drag crate can load it as-is. The app icon is the fallback for a payload
/// without one — multiples and unknown types already arrive with the panel's
/// generic file icon, so this covers a missing style asset rather than a
/// missing type.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn preview_image(icon: Option<&Path>) -> Option<drag::Image> {
    if let Some(icon) = icon.filter(|path| path.is_file()) {
        return Some(drag::Image::File(icon.to_path_buf()));
    }
    fallback_preview_image()
}

/// The app icon, scaled once to a 64 px square.
///
/// The packaged icon is 256 px, which AppKit would draw at its intrinsic size
/// (a quarter of the window); the drag crate takes the size from the image and
/// has no sizing option.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn fallback_preview_image() -> Option<drag::Image> {
    use std::sync::OnceLock;

    // One decode per process: a drag starts many times, the icon never changes.
    static PREVIEW: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let png = PREVIEW.get_or_init(|| {
        let icon = image::open(crate::paths::PATH_ENGINE_ICON).ok()?;
        let icon = icon.resize_exact(64, 64, image::imageops::FilterType::Lanczos3);
        let mut png = std::io::Cursor::new(Vec::new());
        icon.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(png.into_inner())
    });
    png.clone().map(drag::Image::Raw)
}
