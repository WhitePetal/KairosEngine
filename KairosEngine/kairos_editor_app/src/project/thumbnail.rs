//! Decoded previews for the Project panel's texture rows.
//!
//! The asset browser draws a texture row from the texture itself (T16), so the
//! panel needs a small image in the row's 18 px icon box. Decoding belongs here,
//! on the host side, for three reasons: the UI thread must not read files, a 4K
//! texture must not be uploaded at full size to paint an icon, and a slow decode
//! must not stall a frame.
//!
//! The cache is lazy and asynchronous. HostView::project_thumbnail asks for one
//! path; the first call starts a worker thread that decodes and downscales the
//! image, and returns None (the row keeps its family icon). A later call uploads
//! the finished image as an egui texture and returns its id. Entries are keyed by
//! the absolute path. A watcher change invalidates only the paths that actually
//! changed, and a file operation carries the cached preview over to the new path
//! so a rename neither blanks the old row nor starts a fresh decode for the new
//! one. An invalidated preview stays painted while its replacement decodes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use kairos_editor_core::project::RelPath;

/// Longest edge of a decoded preview, in pixels.
///
/// Bigger than the 18 px icon box so a future grid view (M9) can reuse the same
/// cache without decoding again; the GPU cost of 32 x 32 is negligible.
const THUMBNAIL_PX: u32 = 32;
/// Files larger than this are not decoded: an asset browser should not pull a
/// 200 MB image into memory to paint an 18 px row icon.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// The host's preview cache: one entry per absolute file path.
#[derive(Default)]
pub(crate) struct Thumbnails {
    entries: Mutex<HashMap<PathBuf, Entry>>,
}

enum Entry {
    /// A decode is running; the receiver yields the image, or None when the file
    /// is not an image, is too large or could not be read. `previous` is the
    /// preview already on screen before a refresh: it keeps painting until the
    /// replacement arrives, so re-decoding never falls back to the type icon.
    Loading {
        result: Receiver<Option<ColorImage>>,
        previous: Option<TextureHandle>,
    },
    /// Decoded, uploaded and ready to paint.
    Ready(TextureHandle),
    /// The file changed since this preview was decoded. It remains displayable
    /// until the next `get` starts a refresh, so invalidation is not a blank
    /// frame.
    Stale(TextureHandle),
    /// Decoding failed (or the file is not an image): do not retry every frame.
    Failed,
}

impl Thumbnails {
    /// Invalidate the previews below changed project-relative paths.
    ///
    /// Called when the watcher reports external changes. Only a changed file (or
    /// a cached preview below a changed directory) loses its ready state; an
    /// unrelated texture keeps its exact preview. A previously painted preview
    /// remains available to `get` while the fresh decode runs, and a failed or
    /// not-yet-started entry is dropped so the next request starts over.
    pub(crate) fn invalidate(&self, root: &str, changed: &[RelPath]) {
        if changed.is_empty() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut remove = Vec::new();
        for (path, entry) in entries.iter_mut() {
            let Some(relative) = cached_relative(root, path) else {
                continue;
            };
            if !changed
                .iter()
                .any(|changed| relative == *changed || relative.is_under(changed))
            {
                continue;
            }
            if !invalidate_entry(entry) {
                remove.push(path.clone());
            }
        }
        for path in remove {
            entries.remove(&path);
        }
    }

    /// Drop previews whose files no longer exist.
    ///
    /// Called after a scan has landed: an old-path alias from a rename is kept
    /// only until the tree stops drawing that row, then its texture can be
    /// released. Checking existence only after the scan also means a watcher
    /// report that arrives early cannot blank a row that is still on screen.
    pub(crate) fn prune_missing(&self) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.retain(|path, _| path.exists());
    }

    /// Carry ready previews over to the paths a file operation produced.
    ///
    /// A rename or move reports its `(from, to)` pairs before the follow-up
    /// scan lands. The old path is kept as well: the tree still paints the old
    /// row until that scan completes and `prune_missing` removes the alias. The
    /// watcher's change report refreshes the new path in the background without
    /// ever blanking the visible texture.
    pub(crate) fn rename(&self, root: &str, moved: &[(RelPath, RelPath)]) {
        if moved.is_empty() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut aliases = Vec::new();
        for (path, entry) in entries.iter() {
            let Some(relative) = cached_relative(root, path) else {
                continue;
            };
            let Some(target) = moved.iter().find_map(|(from, to)| {
                let suffix = relative.strip_prefix(from)?;
                Some(to.join(&suffix))
            }) else {
                continue;
            };
            if target == relative {
                continue;
            }
            let new_path = Path::new(root).join(target.as_str());
            match entry {
                Entry::Ready(texture) => {
                    aliases.push((new_path, Entry::Ready(texture.clone())));
                }
                Entry::Stale(texture) => {
                    aliases.push((new_path, Entry::Stale(texture.clone())));
                }
                Entry::Loading {
                    previous: Some(texture),
                    ..
                } => {
                    aliases.push((new_path, Entry::Stale(texture.clone())));
                }
                Entry::Loading { previous: None, .. } | Entry::Failed => {}
            }
        }
        for (path, entry) in aliases {
            entries.insert(path, entry);
        }
    }

    /// The preview of relative below root, starting its decode on first use.
    ///
    /// None means "not ready": the caller keeps its family icon and asks again
    /// next frame. The texture upload happens on the asking (UI) thread, which
    /// is the only thread that may touch the egui context.
    pub(crate) fn get(&self, ctx: &Context, root: &str, relative: &str) -> Option<TextureId> {
        let path = Path::new(root).join(relative);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        if let Some(entry) = entries.get_mut(&path) {
            match entry {
                Entry::Ready(texture) => return Some(texture.id()),
                Entry::Failed => return None,
                Entry::Stale(_) => {
                    let Entry::Stale(previous) = std::mem::replace(entry, Entry::Failed) else {
                        unreachable!("the entry was just matched as Stale");
                    };
                    let id = previous.id();
                    match spawn_decode(&path) {
                        Some(result) => {
                            *entry = Entry::Loading {
                                result,
                                previous: Some(previous),
                            };
                        }
                        None => *entry = Entry::Stale(previous),
                    }
                    return Some(id);
                }
                Entry::Loading { result, previous } => match result.try_recv() {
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
                    Err(TryRecvError::Empty) => {
                        return previous.as_ref().map(TextureHandle::id);
                    }
                    Err(TryRecvError::Disconnected) => {
                        *entry = Entry::Failed;
                        return None;
                    }
                },
            }
        }

        match spawn_decode(&path) {
            Some(result) => {
                entries.insert(
                    path,
                    Entry::Loading {
                        result,
                        previous: None,
                    },
                );
            }
            None => {
                entries.insert(path, Entry::Failed);
            }
        }
        None
    }
}

/// Start one background decode for `path`.
///
/// A dropped receiver means the cache invalidated the entry while the worker
/// ran: the answer is no longer wanted.
fn spawn_decode(path: &Path) -> Option<Receiver<Option<ColorImage>>> {
    let (sender, receiver) = mpsc::channel();
    let worker_path = path.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name(String::from("project-thumbnail"))
        .spawn(move || {
            let _ = sender.send(decode(&worker_path));
        });
    spawned.ok().map(|_| receiver)
}

/// The project-relative path of a cache key, when it lives below `root`.
fn cached_relative(root: &str, path: &Path) -> Option<RelPath> {
    let relative = path.strip_prefix(Path::new(root)).ok()?;
    super::to_rel_path(relative)
}

/// Mark one entry changed, keeping its last painted texture if it has one.
///
/// Returns `false` when the entry has nothing worth keeping and should be
/// dropped so the next `get` retries from scratch.
fn invalidate_entry(entry: &mut Entry) -> bool {
    match entry {
        Entry::Ready(_) => {
            let Entry::Ready(texture) = std::mem::replace(entry, Entry::Failed) else {
                unreachable!("the entry was just matched as Ready");
            };
            *entry = Entry::Stale(texture);
            true
        }
        Entry::Stale(_) => true,
        Entry::Loading { previous, .. } => match previous.take() {
            Some(texture) => {
                *entry = Entry::Stale(texture);
                true
            }
            None => false,
        },
        Entry::Failed => false,
    }
}

/// Decode one file into a downscaled ColorImage, or None when it is not a
/// readable image or too large to be worth it.
fn decode(path: &Path) -> Option<ColorImage> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let image = image::open(path).ok()?;
    let thumbnail = image.thumbnail(THUMBNAIL_PX, THUMBNAIL_PX).to_rgba8();
    let size = [thumbnail.width() as usize, thumbnail.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, thumbnail.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG fixture in the OS temp directory: width x height, solid red.
    fn png_fixture(width: u32, height: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kairos-thumbnail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(format!("{width}x{height}.png"));
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 40, 40, 255]));
        image.save(&path).expect("write png");
        path
    }

    #[test]
    fn a_png_decodes_to_a_downscaled_square_bounded_image() {
        let path = png_fixture(100, 50);
        let image = decode(&path).expect("an image decodes");
        assert_eq!(
            image.resolution(),
            [32, 16],
            "the longest edge is the thumbnail box"
        );
    }

    #[test]
    fn a_non_image_file_is_not_decoded() {
        let path =
            std::env::temp_dir().join(format!("kairos-thumbnail-text-{}.txt", std::process::id()));
        std::fs::write(&path, b"not an image").expect("write");
        assert!(decode(&path).is_none());
    }

    #[test]
    fn an_oversized_file_is_not_decoded() {
        let path =
            std::env::temp_dir().join(format!("kairos-thumbnail-big-{}.png", std::process::id()));
        let file = std::fs::File::create(&path).expect("create");
        file.set_len(MAX_FILE_BYTES + 1).expect("sparse file");
        assert!(
            decode(&path).is_none(),
            "the size guard runs before the decoder"
        );
    }

    #[test]
    fn the_cache_returns_the_preview_after_the_worker_finishes() {
        let path = png_fixture(64, 64);
        let root = path
            .parent()
            .expect("parent")
            .to_string_lossy()
            .into_owned();
        let relative = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let ctx = Context::default();
        let thumbnails = Thumbnails::default();

        assert_eq!(
            thumbnails.get(&ctx, &root, &relative),
            None,
            "the first ask starts the decode and has nothing to paint yet"
        );

        let mut id = None;
        for _ in 0..200 {
            if let Some(found) = thumbnails.get(&ctx, &root, &relative) {
                id = Some(found);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let id = id.expect("the worker must deliver the preview");
        assert_eq!(
            thumbnails.get(&ctx, &root, &relative),
            Some(id),
            "a ready preview is cached, not decoded again"
        );

        thumbnails.invalidate(&root, &[RelPath::parse(&relative).expect("fixture path")]);
        assert_eq!(
            thumbnails.get(&ctx, &root, &relative),
            Some(id),
            "an invalidated preview is still painted while the fresh decode runs"
        );
    }

    #[test]
    fn a_watcher_change_refreshes_only_the_changed_preview_without_blanking_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().to_string_lossy().into_owned();
        let a = dir.path().join("a.png");
        let b = dir.path().join("b.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([200, 40, 40, 255]))
            .save(&a)
            .expect("write a");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([40, 40, 200, 255]))
            .save(&b)
            .expect("write b");
        let ctx = Context::default();
        let thumbnails = Thumbnails::default();
        let wait = |relative: &str| {
            for _ in 0..200 {
                if let Some(id) = thumbnails.get(&ctx, &root, relative) {
                    return Some(id);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            None
        };
        let a_id = wait("a.png").expect("a is ready");
        let b_id = wait("b.png").expect("b is ready");

        image::RgbaImage::from_pixel(32, 32, image::Rgba([40, 40, 200, 255]))
            .save(&a)
            .expect("replace a");
        let changed = [RelPath::parse("a.png").expect("fixture path")];
        thumbnails.invalidate(&root, &changed);
        assert!(
            matches!(
                thumbnails
                    .entries
                    .lock()
                    .expect("cache lock")
                    .get(&Path::new(&root).join("b.png")),
                Some(Entry::Ready(_))
            ),
            "the untouched path stays Ready rather than queueing a refresh"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "a.png"),
            Some(a_id),
            "the invalidated cell keeps its old preview until the replacement lands"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "b.png"),
            Some(b_id),
            "the untouched texture is not invalidated"
        );

        let mut refreshed = None;
        for _ in 0..200 {
            match thumbnails.get(&ctx, &root, "a.png") {
                Some(id) if id != a_id => {
                    refreshed = Some(id);
                    break;
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        assert!(
            refreshed.is_some(),
            "the changed image eventually swaps in a fresh texture"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "b.png"),
            Some(b_id),
            "refreshing one path never touches an unrelated ready preview"
        );
    }

    #[test]
    fn a_rename_carries_ready_previews_to_the_new_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().to_string_lossy().into_owned();
        let source = dir.path().join("hero.png");
        let moved = dir.path().join("renamed");
        std::fs::create_dir_all(dir.path().join("art/nested")).expect("source directory");
        let nested = dir.path().join("art/nested/hero.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([200, 40, 40, 255]))
            .save(&source)
            .expect("write source");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([40, 40, 200, 255]))
            .save(&nested)
            .expect("write nested");
        let ctx = Context::default();
        let thumbnails = Thumbnails::default();
        let wait = |relative: &str| {
            for _ in 0..200 {
                if let Some(id) = thumbnails.get(&ctx, &root, relative) {
                    return id;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("{relative} never became ready");
        };
        let hero_id = wait("hero.png");
        let nested_id = wait("art/nested/hero.png");

        std::fs::rename(&source, dir.path().join("renamed.png")).expect("rename file");
        std::fs::rename(dir.path().join("art"), &moved).expect("rename directory");
        assert_eq!(
            thumbnails.get(&ctx, &root, "renamed.png"),
            None,
            "without the rename report the new path would still start cold"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "art/nested/hero.png"),
            Some(nested_id),
            "the renamed directory hides its old subtree once the scan lands"
        );
        thumbnails.rename(
            &root,
            &[
                (
                    RelPath::parse("hero.png").expect("fixture path"),
                    RelPath::parse("renamed.png").expect("fixture path"),
                ),
                (
                    RelPath::parse("art").expect("fixture path"),
                    RelPath::parse("renamed").expect("fixture path"),
                ),
            ],
        );

        assert_eq!(
            thumbnails.get(&ctx, &root, "renamed.png"),
            Some(hero_id),
            "a renamed file paints its ready preview immediately"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "renamed/nested/hero.png"),
            Some(nested_id),
            "a renamed directory maps every cached descendant path"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "hero.png"),
            Some(hero_id),
            "the old path remains painted until the follow-up scan replaces the tree"
        );

        thumbnails.invalidate(
            &root,
            &[
                RelPath::parse("hero.png").expect("fixture path"),
                RelPath::parse("renamed.png").expect("fixture path"),
                RelPath::parse("renamed").expect("fixture path"),
            ],
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "renamed.png"),
            Some(hero_id),
            "the watcher's follow-up invalidation still paints the carried preview"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "renamed/nested/hero.png"),
            Some(nested_id),
            "the watcher's follow-up invalidation still paints the moved directory's preview"
        );
        assert_eq!(
            thumbnails.get(&ctx, &root, "hero.png"),
            Some(hero_id),
            "the old path stays paintable until the follow-up scan lands"
        );
        thumbnails.prune_missing();
        assert_eq!(
            thumbnails.get(&ctx, &root, "hero.png"),
            None,
            "after the scan, the vanished old path's alias is dropped"
        );
    }
}
