//! The Project panel's drag-out: hand dragged project entries to the OS.
//!
//! egui only knows a drag inside this window — when the pointer leaves, its
//! `hover_pos` goes away and the gesture can end no further than the window
//! edge. To drop a `.glb` on Blender (or a file on Finder, ...) the host has to
//! start a native drag session instead. [`start`] is that call: the panel asks
//! for it through [`ProjectEffect::DragOut`], the app's effect executor runs it
//! on the event-loop thread.
//!
//! Windows uses the [`drag`] crate (`DoDragDrop`). macOS has its own
//! `NSDraggingSession` code below instead of the crate's macOS backend: the
//! crate sets the dragging frame in **window** coordinates, but AppKit reads
//! the frame in the coordinate system of the view that starts the session, and
//! winit's content view is flipped (top-left origin). The image therefore
//! started at a mirrored point and AppKit's built-in animation slid it to the
//! pointer, which is the "icon flies in from the start point" the panel showed.
//! We mirror the pointer into the content view's flipped coordinates before
//! placing the image (the same point AppKit's `convertPoint:fromView:` returns),
//! so the drag image is born under the cursor.
//!
//! Both backends run their own modal loop until the drop is accepted or
//! cancelled, so this call blocks and only returns once the OS gesture is over;
//! the app then has to give egui the mouse-up it never saw (the host layer does
//! that through the pointer release the effect executor requests). Linux has no
//! usable backend for a winit window (the `drag` crate needs a GTK window), so
//! [`start`] is a stub there: the gesture still ends in-window, with the
//! failure the executor shows.
//!
//! [`ProjectEffect::DragOut`]: kairos_editor_core::ProjectEffect::DragOut

use std::path::{Path, PathBuf};

use winit::window::Window;

/// The image that follows the cursor during the drag.
///
/// The Project panel passes the icon file its row draws for the dragged entry
/// (a type icon, or the folder icon); the file is a ready-made 64 px image, so
/// the backend can load it as-is. The app icon is the fallback for a payload
/// without one — multiples and unknown types already arrive with the panel's
/// generic file icon, so this covers a missing style asset rather than a
/// missing type.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn fallback_preview_png() -> Option<Vec<u8>> {
    use std::sync::OnceLock;

    // One decode per process: a drag starts many times, the icon never changes.
    static PREVIEW: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    PREVIEW
        .get_or_init(|| {
            let icon = image::open(crate::paths::PATH_ENGINE_ICON).ok()?;
            let icon = icon.resize_exact(64, 64, image::imageops::FilterType::Lanczos3);
            let mut png = std::io::Cursor::new(Vec::new());
            icon.write_to(&mut png, image::ImageFormat::Png).ok()?;
            Some(png.into_inner())
        })
        .clone()
}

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
    #[cfg(target_os = "macos")]
    {
        macos::start(window, files, preview_icon)
    }

    #[cfg(target_os = "windows")]
    {
        windows::start(window, files, preview_icon)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, files, preview_icon);
        Err(String::from(
            "dragging files out of the editor is not supported on this platform yet",
        ))
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::path::{Path, PathBuf};

    use winit::window::Window;

    use super::fallback_preview_png;

    /// `DoDragDrop` while the pointer is over another application.
    pub(super) fn start(
        window: &Window,
        files: &[PathBuf],
        preview_icon: Option<&Path>,
    ) -> Result<(), String> {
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

    fn preview_image(icon: Option<&Path>) -> Option<drag::Image> {
        if let Some(icon) = icon.filter(|path| path.is_file()) {
            return Some(drag::Image::File(icon.to_path_buf()));
        }
        fallback_preview_png().map(drag::Image::Raw)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::{Path, PathBuf};

    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    };
    use objc2_app_kit::{
        NSApp, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
        NSDraggingSource, NSEvent, NSEventModifierFlags, NSEventType, NSImage, NSView,
    };
    use objc2_core_foundation::CGFloat;
    use objc2_foundation::{NSArray, NSData, NSPoint, NSRect, NSSize, NSString, NSURL};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    use super::fallback_preview_png;

    struct DragSourceIvars {
        entries: usize,
    }

    // The session's source: it grants Copy (a File drop into Blender/Finder reads
    // the source file; the project keeps it) and logs how the gesture ended.
    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KairosDragSource"]
        #[ivars = DragSourceIvars]
        struct DragSource;

        unsafe impl NSObjectProtocol for DragSource {}

        unsafe impl NSDraggingSource for DragSource {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            unsafe fn dragging_session(
                &self,
                session: &NSDraggingSession,
                _context: NSDraggingContext,
            ) -> NSDragOperation {
                // macOS's default (an image sliding back to where the session
                // started on cancel) is the behaviour the `drag` crate keeps.
                session.setAnimatesToStartingPositionsOnCancelOrFail(true);
                NSDragOperation::Copy
            }

            #[unsafe(method(draggingSession:endedAtPoint:operation:))]
            unsafe fn dragging_session_ended(
                &self,
                _session: &NSDraggingSession,
                _ended_at_point: NSPoint,
                operation: NSDragOperation,
            ) {
                let result = if operation == NSDragOperation::None {
                    "Cancel"
                } else {
                    "Dropped"
                };
                kairos_log::info!(
                    target: "kairos_editor",
                    "project drag-out: {result} for {} entries",
                    self.ivars().entries
                );
            }
        }
    );

    impl DragSource {
        fn new(entries: usize, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DragSourceIvars { entries });
            unsafe { msg_send![super(this), init] }
        }
    }

    /// The `NSDraggingImage` for the payload: the entry's icon file when it can
    /// be read, otherwise the app icon scaled to the same 64 px preview.
    fn preview_image(icon: Option<&Path>) -> Option<Retained<NSImage>> {
        if let Some(path) = icon.filter(|path| path.is_file()) {
            let image = NSImage::initByReferencingFile(
                NSImage::alloc(),
                &NSString::from_str(&path.to_string_lossy()),
            );
            if image.is_some() {
                return image;
            }
        }
        let data = NSData::from_vec(fallback_preview_png()?);
        NSImage::initWithData(NSImage::alloc(), &data)
    }

    /// The pointer location in the content view's coordinate system.
    ///
    /// `mouseLocationOutsideOfEventStream` is in window coordinates (origin at
    /// the bottom-left), while `setDraggingFrame:contents:` takes the view's
    /// coordinates. Winit's NSView is flipped (`isFlipped == YES`, origin at the
    /// top-left), so the y axis is mirrored about the content height. That is
    /// also what AppKit's `convertPoint:fromView:` returns for the content view;
    /// `start` debug-asserts the agreement.
    fn view_point_in_content_view(window_point: NSPoint, content_height: CGFloat) -> NSPoint {
        NSPoint::new(window_point.x, content_height - window_point.y)
    }

    /// `NSDraggingSession` with `files` as the dragged file URLs.
    ///
    /// `setDraggingFrame:contents:` reads its frame in the coordinate system of
    /// the view that starts the session — winit's content view, which is
    /// flipped (origin at the top-left). `mouseLocationOutsideOfEventStream` is
    /// in window coordinates (origin at the bottom-left), so handing it straight
    /// to `setDraggingFrame` put the image at the mirrored point; AppKit then
    /// animated it to the pointer. [`view_point_in_content_view`] bridges the
    /// two, and the image starts centred on the cursor.
    pub(super) fn start(
        window: &Window,
        files: &[PathBuf],
        preview_icon: Option<&Path>,
    ) -> Result<(), String> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err(String::from(
                "a native drag has to start on the main thread",
            ));
        };
        let Ok(RawWindowHandle::AppKit(handle)) = window.window_handle().map(|h| h.as_raw()) else {
            return Err(String::from("unsupported window handle"));
        };
        let ns_view = unsafe { &*(handle.ns_view.as_ptr() as *const NSView) };
        let Some(ns_window) = ns_view.window() else {
            return Err(String::from("the window handle has no NSWindow"));
        };
        let Some(content_view) = ns_window.contentView() else {
            return Err(String::from("the NSWindow has no content view"));
        };

        let image = preview_image(preview_icon).ok_or_else(|| {
            format!(
                "the drag preview image {} could not be read",
                crate::paths::PATH_ENGINE_ICON
            )
        })?;

        let window_point = ns_window.mouseLocationOutsideOfEventStream();
        let view_point =
            view_point_in_content_view(window_point, content_view.bounds().size.height);
        debug_assert!(
            {
                let converted = content_view.convertPoint_fromView(window_point, None);
                (converted.x - view_point.x).abs() < 0.01
                    && (converted.y - view_point.y).abs() < 0.01
            },
            "the flipped-view formula must agree with AppKit's conversion"
        );
        let image_size: NSSize = image.size();
        let image_rect = NSRect::new(
            NSPoint::new(
                view_point.x - image_size.width / 2.0,
                view_point.y - image_size.height / 2.0,
            ),
            image_size,
        );

        let mut items = Vec::with_capacity(files.len());
        for path in files {
            let ns_url = NSURL::fileURLWithPath_isDirectory(
                &NSString::from_str(&path.display().to_string()),
                path.is_dir(),
            );
            let item = NSDraggingItem::initWithPasteboardWriter(
                NSDraggingItem::alloc(),
                &ProtocolObject::from_retained(ns_url),
            );
            unsafe {
                item.setDraggingFrame_contents(image_rect, Some(&*image));
            }
            items.push(item);
        }
        let items = NSArray::from_retained_slice(&items);

        let timestamp = NSApp(mtm)
            .currentEvent()
            .map(|event| event.timestamp())
            .unwrap_or(0.0);
        let drag_event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged,
            window_point,
            NSEventModifierFlags::empty(),
            timestamp,
            ns_window.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
        .ok_or_else(|| String::from("could not create the drag event"))?;

        let entries = files.len();
        kairos_log::info!(
            target: "kairos_editor",
            "project drag-out: starting a native drag for {entries} entries"
        );
        let source = DragSource::new(entries, mtm);
        let _session = content_view.beginDraggingSessionWithItems_event_source(
            &items,
            &drag_event,
            &ProtocolObject::<dyn NSDraggingSource>::from_retained(source),
        );
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_drag_preview_pointer_is_converted_into_the_flipped_content_view() {
            // Window 800 pt tall, pointer 100 pt above the bottom: in winit's
            // flipped content view that is 100 pt from the top.
            let window_point = NSPoint::new(100.0, 100.0);
            let view_point = view_point_in_content_view(window_point, 800.0);
            assert_eq!((view_point.x, view_point.y), (100.0, 700.0));
            // The `drag` crate used `window_point` unchanged as the dragging
            // frame: that equality is the bug the panel showed as the icon
            // flying in from the start point before AppKit moved it to the cursor.
            assert_ne!(view_point.y, window_point.y);
        }
    }
}
