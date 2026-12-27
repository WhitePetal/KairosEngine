//! OS application icons for the External Launchers panel.
//!
//! The panel shows a detected editor with its real icon, the way the OS draws
//! it. The platform crate owns native extraction (`NSWorkspace` on macOS,
//! shell icons on Windows, the icon theme on Linux); this controller owns the
//! cache, worker-thread decode and GPU texture upload. `HostView::application_icon`
//! is the seam: the panel asks by program path and paints the returned texture,
//! so the first frame never blocks on the disk or AppKit.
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
    let bytes = kairos_editor_platform::external_apps::icon_bytes(path)?;
    let image = image::load_from_memory(&bytes).ok()?;
    let icon = image.thumbnail(ICON_PX, ICON_PX).to_rgba8();
    let size = [icon.width() as usize, icon.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, icon.as_raw()))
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
        let bytes = kairos_editor_platform::external_apps::icon_bytes(bundle)
            .expect("NSWorkspace gives the bundle icon");
        assert!(!bytes.is_empty());
        let image = load(bundle).expect("the extracted icon decodes");
        assert!(image.resolution()[0] <= ICON_PX as usize);
        assert!(image.resolution()[1] <= ICON_PX as usize);
    }
}
