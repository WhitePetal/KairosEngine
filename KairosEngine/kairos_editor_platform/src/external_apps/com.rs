//! A single-threaded COM apartment for shell calls made on worker threads.
//!
//! The editor extracts icons and runs installers on its own worker threads.
//! Windows shell APIs (`SHGetFileInfoW`, `ShellExecuteExW`) expect the calling
//! thread to have initialized COM; entering the apartment here and leaving it
//! in `Drop` keeps every early return balanced.

#[cfg(target_os = "windows")]
pub(super) struct ComApartment {
    initialized: bool,
}

#[cfg(target_os = "windows")]
impl ComApartment {
    pub(super) fn enter() -> Self {
        use windows_sys::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
        };

        // SAFETY: a null reserved pointer is allowed; the matching
        // CoUninitialize runs in Drop when the call succeeded.
        let result = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self {
            initialized: result >= 0,
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: every successful CoInitializeEx is paired with one
            // CoUninitialize on the same thread.
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
    }
}
