//! Native application icon extraction.
//!
//! Each platform asks its own shell / workspace / icon theme for the icon the
//! desktop draws for `path`, returning encoded image bytes the caller can
//! decode. A missing path or an unsupported platform returns `None`.

use std::path::Path;
// ---------------------------------------------------------------------------
// macOS: the icon NSWorkspace draws for the application bundle.
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
pub fn icon_bytes(path: &Path) -> Option<Vec<u8>> {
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

/// Serializes shell icon extraction across the editor's icon worker threads.
///
/// Fresh threads calling `SHGetFileInfoW` at the same moment race while the
/// shell warms up: some calls return no icon even for valid executables. The
/// editor spawns one worker per detected application, so without this lock
/// several icons of the first detection pass fail together and stay missing.
#[cfg(target_os = "windows")]
static ICON_EXTRACTION: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "windows")]
pub fn icon_bytes(path: &Path) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, ReleaseDC,
    };
    use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    // `SHGetFileInfoW` needs a COM apartment. The editor extracts each icon on
    // its own worker thread, so enter one here and leave it on every return
    // path; otherwise parallel extractions fail intermittently and the
    // editor remembers the application as having no icon.
    let _com = super::com::ComApartment::enter();
    // Serialize the shell call itself: the extraction already runs off the UI
    // thread, so queueing behind another icon costs nothing visible.
    let _serial = ICON_EXTRACTION
        .lock()
        .unwrap_or_else(|error| error.into_inner());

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
pub fn icon_bytes(path: &Path) -> Option<Vec<u8>> {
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
pub fn icon_bytes(_path: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;

    /// The editor extracts one icon per worker thread. Parallel shell calls on
    /// fresh threads used to fail while the shell warmed up, leaving some
    /// detected applications with the placeholder for the whole session.
    #[test]
    fn concurrent_shell_icon_extractions_all_return_an_icon() {
        let system_root = std::env::var_os("SystemRoot").expect("Windows defines SystemRoot");
        let executable = Path::new(&system_root).join("System32").join("cmd.exe");
        assert!(
            executable.exists(),
            "the system shell exists at {}",
            executable.display()
        );
        let executable = Arc::new(executable);
        for round in 0..8 {
            let barrier = Arc::new(Barrier::new(4));
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let executable = executable.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        barrier.wait();
                        icon_bytes(&executable)
                    })
                })
                .collect();
            for handle in handles {
                let bytes = handle
                    .join()
                    .expect("the extraction thread did not panic")
                    .unwrap_or_else(|| panic!("round {round}: the shell returned no icon"));
                assert!(!bytes.is_empty());
            }
        }
    }
}
