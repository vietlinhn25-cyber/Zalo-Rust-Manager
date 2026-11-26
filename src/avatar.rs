//! Account avatar loading: decode an image file into an egui texture and cache
//! it in memory so it is never re-decoded per frame.
//!
//! SAFETY: this module only *reads* image files. It never writes, moves, or
//! removes anything, and it creates no junctions or symlinks.
//!
//! Decoding uses the pure-Rust `image` crate (PNG/JPEG/WebP) — there is no
//! C/C++ dependency.

use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Longest edge, in pixels, that an avatar texture is downscaled to. Keeping
/// textures small bounds GPU memory even if a user picks a huge photo.
const MAX_EDGE: u32 = 128;

/// Cache entry for one avatar source path.
struct Entry {
    /// The texture uploaded to the GPU.
    texture: egui::TextureHandle,
    /// The file's last-modified stamp at load time, so a changed file reloads.
    modified: Option<std::time::SystemTime>,
}

/// In-memory avatar texture cache keyed by source path.
#[derive(Default)]
pub struct AvatarCache {
    entries: HashMap<PathBuf, Entry>,
    /// Paths that failed to decode, remembered so we do not retry every frame.
    failed: HashMap<PathBuf, Option<std::time::SystemTime>>,
}

impl AvatarCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a texture handle for `path`, decoding and caching it on first use.
    ///
    /// Returns `None` when the file is missing, unchanged-but-previously-failed,
    /// or cannot be decoded. The decode result is cached, so repeated calls in a
    /// frame loop are effectively free.
    pub fn get(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureId> {
        let meta_modified = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());

        // Already loaded and unchanged?
        if let Some(entry) = self.entries.get(path) {
            if entry.modified == meta_modified {
                return Some(entry.texture.id());
            }
        }

        // Known-bad and unchanged?
        if let Some(prev) = self.failed.get(path) {
            if *prev == meta_modified {
                return None;
            }
            self.failed.remove(path);
        }

        // (Re)load.
        match decode_to_rgba(path) {
            Some((w, h, rgba)) => {
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                let texture = ctx.load_texture(
                    format!("avatar:{}", path.display()),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                let id = texture.id();
                self.entries.insert(
                    path.to_path_buf(),
                    Entry {
                        texture,
                        modified: meta_modified,
                    },
                );
                Some(id)
            }
            None => {
                self.failed.insert(path.to_path_buf(), meta_modified);
                None
            }
        }
    }

    /// Drops cached textures that are no longer referenced by any account, so
    /// the cache cannot grow without bound as accounts come and go.
    pub fn retain_paths(&mut self, keep: &[PathBuf]) {
        self.entries.retain(|p, _| keep.contains(p));
        self.failed.retain(|p, _| keep.contains(p));
    }
}

/// Decodes an image file and downscales it to at most `MAX_EDGE` on its longest
/// side, returning tightly-packed RGBA8 bytes.
fn decode_to_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::open(path).ok()?;
    let img = img.thumbnail(MAX_EDGE, MAX_EDGE);
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((w, h, rgba.into_raw()))
}
