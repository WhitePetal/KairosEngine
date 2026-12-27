//! Applications an installer registered with Windows' "Apps & features" list.
//!
//! Installers record their destination in the Uninstall key. That is the
//! machine-level source that still knows a program when the user chose another
//! drive or folder than `%ProgramFiles%` / `%LOCALAPPDATA%` (for example
//! `D:\Blender` or `D:\Krita (x64)`), so the detection pass can probe those
//! locations without walking every disk. Entries without a `DisplayName` or a
//! usable `InstallLocation` are skipped.

use std::path::PathBuf;

use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
};

const UNINSTALL_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

/// One program registered under the Windows Uninstall keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredApp {
    /// `DisplayName`, the name shown in Apps & features.
    pub display_name: String,
    /// `DisplayVersion` when the installer wrote one.
    pub display_version: Option<String>,
    /// `InstallLocation`, with surrounding quotes and whitespace removed.
    pub install_location: PathBuf,
    /// `UninstallString`; detection uses it to recognise Steam-managed copies.
    pub uninstall_string: Option<String>,
}

/// Every program an installer registered for the current user or the machine.
///
/// Both registry views (64-bit and 32-bit) of `HKLM` and `HKCU` are read, so a
/// 32-bit installer on a 64-bit system and a per-user installer both show up.
/// The same entry can appear in more than one view; it is returned once. A
/// missing key or a malformed value is skipped: the registry is an optional
/// discovery source and must never fail a detection pass.
pub fn registered_apps() -> Vec<RegisteredApp> {
    let mut apps = Vec::new();
    for (root, view) in [
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_32KEY),
    ] {
        collect_view(root, view, &mut apps);
    }
    apps
}

/// A registry key handle closed on every exit path.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: `self.0` was opened successfully and is closed exactly once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn collect_view(root: HKEY, view: u32, apps: &mut Vec<RegisteredApp>) {
    let Some(uninstall) = open_key(root, UNINSTALL_SUBKEY, view) else {
        return;
    };
    for name in subkey_names(uninstall.0) {
        let Some(key) = open_key(uninstall.0, &name, view) else {
            continue;
        };
        let Some(display_name) = query_string(key.0, "DisplayName") else {
            continue;
        };
        let Some(install_location) = query_string(key.0, "InstallLocation")
            .as_deref()
            .and_then(clean_location)
        else {
            continue;
        };
        let display_version = query_string(key.0, "DisplayVersion");
        let uninstall_string = query_string(key.0, "UninstallString");
        let duplicate = apps.iter().any(|app: &RegisteredApp| {
            app.display_name == display_name
                && app.install_location == install_location
                && app.display_version == display_version
        });
        if duplicate {
            continue;
        }
        apps.push(RegisteredApp {
            display_name,
            display_version,
            install_location,
            uninstall_string,
        });
    }
}

fn open_key(root: HKEY, subkey: &str, view: u32) -> Option<Key> {
    let subkey = wide(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `subkey` is NUL-terminated; `key` is only read after success.
    let status = unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ | view, &mut key) };
    (status == ERROR_SUCCESS && !key.is_null()).then_some(Key(key))
}

fn subkey_names(key: HKEY) -> Vec<String> {
    let mut names = Vec::new();
    let mut index = 0u32;
    loop {
        // Registry key names are at most 255 characters.
        let mut buffer = [0u16; 512];
        let mut length = buffer.len() as u32;
        // SAFETY: `buffer` holds `length` UTF-16 units; the optional pointers
        // are documented as "reserved" and may be null.
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                buffer.as_mut_ptr(),
                &mut length,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_SUCCESS {
            names.push(String::from_utf16_lossy(&buffer[..length as usize]));
        }
        // Any other status (a name longer than the buffer, or a key deleted
        // mid-scan) applies to this index only; keep walking the siblings.
        index += 1;
    }
    names
}

fn query_string(key: HKEY, name: &str) -> Option<String> {
    let name = wide(name);
    let mut value_type = 0u32;
    let mut bytes = 0u32;
    // SAFETY: the first call only asks for the type and byte length.
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS
        || bytes == 0
        || (value_type != REG_SZ && value_type != REG_EXPAND_SZ)
    {
        return None;
    }
    // One extra unit so a value whose data is not NUL-terminated still has a
    // guard element; the returned byte count decides how much is real.
    let mut buffer = vec![0u16; (bytes as usize).div_ceil(2) + 1];
    let mut bytes_read = (buffer.len() * 2) as u32;
    // SAFETY: `buffer` is sized for `bytes_read`; the value type was checked
    // above, so the data is a UTF-16 string.
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            buffer.as_mut_ptr().cast::<u8>(),
            &mut bytes_read,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let units = (bytes_read as usize / 2).min(buffer.len());
    let trimmed = String::from_utf16_lossy(&buffer[..units])
        .trim_matches('\0')
        .trim()
        .to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn clean_location(raw: &str) -> Option<PathBuf> {
    let cleaned = raw.trim_matches('"').trim();
    let path = PathBuf::from(cleaned);
    (!cleaned.is_empty() && path.is_absolute()).then_some(path)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
