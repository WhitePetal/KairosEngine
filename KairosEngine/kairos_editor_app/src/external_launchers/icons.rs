//! OS application icons for the External Launchers panel.
//!
//! The panel shows a detected editor with its real icon, the way the OS draws
//! it. The host owns that extraction: it is IO (`NSWorkspace` on macOS, shell
//! icons on Windows, the icon theme on Linux) and a GPU texture, neither of
//! which belongs in the UI state tree. `HostView::application_icon` is the
//! seam: the panel asks by program path and paints the returned texture; the
//! controller here decodes on a worker thread and uploads once, so the first
//! frame never blocks on the disk or AppKit.
//!
//! An extraction that fails is remembered as `Failed`: the panel keeps its
//! generic placeholder and the editor does not retry a missing icon every
//! frame. The cache is keyed by the program path, which is what detection and
//! the user's own program choice both name.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};

/// Longest edge of an uploaded icon, in pixels. The panel draws it at about
/// 18 px; 48 keeps it crisp on a 2x display without storing the original
/// 512 px artwork.
const ICON_PX: u32 = 48;

/// The host's application-icon cache: one entry per program path.
#[derive(Default)]
pub(crate) struct AppIcons {
    entries: Mutex<HashMap<PathBuf, Entry>>,
}

enum Entry {
    /// The extractor is running on its named worker thread.
    Loading {
        result: Receiver<Option<ColorImage>>,
    },
    /// Extracted, uploaded and ready to paint.
    Ready(TextureHandle),
    /// No icon could be extracted for this path.
    Failed,
}

impl AppIcons {
    /// The icon of the application at `path`, starting its extraction on first
    /// use. `None` means "not ready (or unavailable)": the caller draws its
    /// fallback badge and asks again next frame.
    pub(crate) fn get(&self, ctx: &Context, path: &str) -> Option<TextureId> {
        let path = PathBuf::from(path);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        if let Some(entry) = entries.get_mut(&path) {
            match entry {
                Entry::Ready(texture) => return Some(texture.id()),
                Entry::Failed => return None,
                Entry::Loading { result } => match result.try_recv() {
                    Ok(Some(image)) => {
                        let name = path.to_string_lossy().into_owned();
                        let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
                        let id = texture.id();
                        *entry = Entry::Ready(texture);
                        return Some(id);
                    }
                    Ok(None) => {
                        *entry = Entry::Failed;
                        return None;
                    }
                    Err(TryRecvError::Empty) => return None,
                    Err(TryRecvError::Disconnected) => {
                        *entry = Entry::Failed;
                        return None;
                    }
                },
            }
        }

        let (sender, receiver) = mpsc::channel();
        let worker_path = path.clone();
        let spawned = std::thread::Builder::new()
            .name(String::from("external-launcher-icon"))
            .spawn(move || {
                let _ = sender.send(load(&worker_path));
            });
        match spawned {
            Ok(_) => {
                entries.insert(path, Entry::Loading { result: receiver });
            }
            Err(_) => {
                entries.insert(path, Entry::Failed);
            }
        }
        None
    }
}

/// Extract, decode and downscale one application icon.
fn load(path: &Path) -> Option<ColorImage> {
    // NSWorkspace hands back a generic icon for a path that is gone; a
    // missing program must keep the panel's placeholder instead.
    if !path.exists() {
        return None;
    }
    let bytes = platform_icon(path)?;
    let image = image::load_from_memory(&bytes).ok()?;
    let icon = image.thumbnail(ICON_PX, ICON_PX).to_rgba8();
    let size = [icon.width() as usize, icon.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, icon.as_raw()))
}

// ---------------------------------------------------------------------------
// macOS: the icon NSWorkspace draws for the application bundle.
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn platform_icon(path: &Path) -> Option<Vec<u8>> {
    use objc2::AnyThread;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSString};

    let path = NSString::from_str(path.to_str()?);
    autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let image = workspace.iconForFile(&path);
        let tiff = image.TIFFRepresentation()?;
        let representation = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)?;
        let properties = NSDictionary::new();
        let png = unsafe {
            representation
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        }?;
        Some(png.to_vec())
    })
}

// ---------------------------------------------------------------------------
// Windows: the shell's large icon for the executable.
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn platform_icon(path: &Path) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, ReleaseDC,
    };
    use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut file_info: SHFILEINFOW = unsafe { zeroed() };
    let found = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut file_info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if found == 0 || file_info.hIcon.is_null() {
        return None;
    }
    let icon = file_info.hIcon;

    let mut icon_info: ICONINFO = unsafe { zeroed() };
    if unsafe { GetIconInfo(icon, &mut icon_info) } == 0 {
        unsafe { DestroyIcon(icon) };
        return None;
    }

    let bitmap_handle = if !icon_info.hbmColor.is_null() {
        icon_info.hbmColor
    } else {
        icon_info.hbmMask
    };
    let result = (|| {
        let mut bitmap: BITMAP = unsafe { zeroed() };
        if unsafe {
            GetObjectW(
                bitmap_handle as *mut c_void,
                size_of::<BITMAP>() as i32,
                &mut bitmap as *mut BITMAP as *mut c_void,
            )
        } == 0
        {
            return None;
        }
        let width = bitmap.bmWidth.max(1) as u32;
        let height = bitmap.bmHeight.max(1) as u32;

        let mut info: BITMAPINFO = unsafe { zeroed() };
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width as i32;
        // Negative height = top-down rows, the order ColorImage expects.
        info.bmiHeader.biHeight = -(height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;

        let mut pixels = vec![0u32; (width * height) as usize];
        let dc = unsafe { GetDC(std::ptr::null_mut()) };
        let lines = unsafe {
            GetDIBits(
                dc,
                bitmap_handle,
                0,
                height,
                pixels.as_mut_ptr() as *mut c_void,
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        unsafe { ReleaseDC(std::ptr::null_mut(), dc) };
        if lines == 0 {
            return None;
        }

        // GDI hands back BGRA with straight alpha. A 24-bit icon ends up with
        // alpha 0 everywhere; the shell expects those pixels opaque.
        let mut rgba = vec![0u8; pixels.len() * 4];
        let mut any_alpha = false;
        for (source, destination) in pixels.iter().zip(rgba.chunks_exact_mut(4)) {
            let value = source.to_le_bytes();
            destination[0] = value[2];
            destination[1] = value[1];
            destination[2] = value[0];
            destination[3] = value[3];
            any_alpha |= value[3] != 0;
        }
        if !any_alpha {
            for pixel in rgba.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }

        let mut png = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        image::ImageEncoder::write_image(
            encoder,
            &rgba,
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
        Some(png)
    })();

    if !icon_info.hbmColor.is_null() {
        unsafe { DeleteObject(icon_info.hbmColor as _) };
    }
    if !icon_info.hbmMask.is_null() {
        unsafe { DeleteObject(icon_info.hbmMask as _) };
    }
    unsafe { DestroyIcon(icon) };
    result
}

// ---------------------------------------------------------------------------
// Linux: a freedesktop icon-theme lookup by executable name.
// ---------------------------------------------------------------------------

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_icon(path: &Path) -> Option<Vec<u8>> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    for root in [
        "/usr/share/icons/hicolor",
        "/usr/share/pixmaps",
        "/usr/local/share/icons/hicolor",
    ] {
        let root = Path::new(root);
        if root.ends_with("pixmaps") {
            for extension in ["png", "svg"] {
                let candidate = root.join(format!("{name}.{extension}"));
                if let Ok(bytes) = std::fs::read(&candidate) {
                    return Some(bytes);
                }
            }
            continue;
        }
        for size in ["256x256", "128x128", "64x64", "48x48", "scalable"] {
            for extension in ["png", "svg"] {
                let candidate = root
                    .join(size)
                    .join("apps")
                    .join(format!("{name}.{extension}"));
                if let Ok(bytes) = std::fs::read(&candidate) {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "windows", unix)))]
fn platform_icon(_path: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_path_is_remembered_as_failed() {
        let ctx = Context::default();
        let icons = AppIcons::default();
        let missing = "/definitely/not/an-installed-editor";
        assert_eq!(icons.get(&ctx, missing), None);
        let mut failed = false;
        for _ in 0..200 {
            let _ = icons.get(&ctx, missing);
            if matches!(
                icons.entries.lock().unwrap().get(Path::new(missing)),
                Some(Entry::Failed)
            ) {
                failed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            failed,
            "a missing path is remembered as a failed extraction"
        );
        assert_eq!(icons.get(&ctx, missing), None, "a failure is not retried");
    }

    /// The real OS extraction, exercised when this machine has the bundle.
    /// CI machines without Blender simply skip it; the extraction remains
    /// covered by the cache test's failure path and the platform compile.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_os_extractor_returns_a_decodable_icon() {
        let bundle = Path::new("/Applications/Blender.app");
        if !bundle.exists() {
            return;
        }
        let bytes = platform_icon(bundle).expect("NSWorkspace gives the bundle icon");
        assert!(!bytes.is_empty());
        let image = load(bundle).expect("the extracted icon decodes");
        assert!(image.resolution()[0] <= ICON_PX as usize);
        assert!(image.resolution()[1] <= ICON_PX as usize);
    }
}
