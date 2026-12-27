//! Window-system details winit's public interface does not cover.
//!
//! Everything platform-specific about the runtime's window chrome lives here,
//! behind one call the loop makes after the window becomes visible. Callers
//! never see HWNDs or platform crates.

use winit::window::Window;

/// Applies the effective window theme to the native window chrome.
///
/// The effective theme is the one winit resolved from [`RuntimeConfig::theme`]
/// and the desktop (`Window::theme()`). On Windows, winit sets its theme before
/// the window is shown, and DWM can keep a light title bar painted from that
/// hidden state until minimize/restore repaints the non-client area. Re-applying
/// the documented immersive-dark attribute after the window is visible and
/// refreshing the frame makes the first visible frame match the theme.
///
/// [`RuntimeConfig::theme`]: crate::runtime::RuntimeConfig::theme
pub(super) fn sync_window_theme(window: &Window) {
    #[cfg(target_os = "windows")]
    windows::sync_theme(window);

    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

#[cfg(target_os = "windows")]
mod windows {
    use std::mem::size_of;
    use std::ptr;

    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Theme, Window};

    pub(super) fn sync_theme(window: &Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };

        let hwnd = handle.hwnd.get() as *mut std::ffi::c_void;
        let dark = i32::from(window.theme() == Some(Theme::Dark));
        let set_dark_mode = |attribute: u32| unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                &dark as *const _ as *const _,
                size_of::<i32>() as u32,
            )
        };
        let mut result = set_dark_mode(DWMWA_USE_IMMERSIVE_DARK_MODE as u32);
        if result < 0 {
            // Windows 10 builds before 20H1 know the same attribute as 19.
            const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
            result = set_dark_mode(DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1);
        }
        if result < 0 {
            log::warn!(
                "failed to apply the window title bar theme (DwmSetWindowAttribute: 0x{result:08X})"
            );
            return;
        }

        unsafe {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}
