// Build script: generates the application icon (pure Rust, no C/C++ libs used by
// the application) and embeds it into the resulting Windows executable.
//
// SAFETY: This script never deletes or removes any file or directory. It only
// writes generated output into `OUT_DIR` (cargo's own build folder).
//
// The icon is produced at build time so that the repository stays self-contained
// and the asset is always consistent. If a pre-made `assets/icon.ico` exists it
// is preferred; otherwise one is synthesized here.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    // Embed the build timestamp so the window title can show exactly which
    // build is running. This is what lets a user tell, at a glance, whether a
    // Frozen reboot actually restored an older executable.
    println!("cargo:rustc-env=ZALO_RUST_BUILD_STAMP={}", build_stamp());

    let out_dir = match env::var("OUT_DIR") {
        Ok(d) => PathBuf::from(d),
        Err(_) => return,
    };

    // Prefer a checked-in icon, otherwise synthesize one at build time.
    let assets_ico = PathBuf::from("assets").join("icon.ico");
    let icon_path = if assets_ico.exists() {
        assets_ico
    } else {
        let generated = out_dir.join("generated_icon.ico");
        let ico_bytes = build_icon_ico();
        if fs::write(&generated, &ico_bytes).is_err() {
            return;
        }
        generated
    };

    // Make the icon path absolute, but strip the `\\?\` verbatim prefix that
    // `canonicalize` adds: the Windows Resource Compiler does not understand it
    // and would emit its own (broken) verbatim form.
    let abs_icon = fs::canonicalize(&icon_path).unwrap_or(icon_path);
    let abs_str = abs_icon.display().to_string();
    let abs_str = abs_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&abs_str)
        .to_string();

    // In a `.rc` file a backslash starts an escape sequence, so every path
    // separator must be doubled (`\t` would otherwise become a TAB).
    let escaped = abs_str.replace('\\', "\\\\");

    // Hand-written resource script: attach the icon as resource id 1.
    let rc_path = out_dir.join("zalo_rust.rc");
    let rc_contents = format!("1 ICON \"{}\"\n", escaped);
    if fs::write(&rc_path, rc_contents).is_err() {
        return;
    }

    // `embed-resource` locates the platform resource compiler provided by the
    // toolchain (`rc.exe` for MSVC, `windres` for GNU), both of which cargo
    // already requires for the target. If neither is present the build fails
    // loudly rather than silently shipping an icon-less executable.
    embed_resource::compile(&rc_path, embed_resource::NONE);
}

/// A `YYYY-MM-DD HH:MM` UTC build timestamp, or `"unknown"` if the clock is
/// unreadable. Pure date arithmetic so the build needs no extra dependency.
fn build_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if secs == 0 {
        return "unknown".to_string();
    }
    let (y, mo, d, h, mi) = civil_from_unix(secs as i64);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// Converts Unix seconds to `(year, month, day, hour, minute)` in UTC.
///
/// Howard Hinnant's `civil_from_days` algorithm, inlined so `build.rs` needs no
/// dependency beyond the standard library.
fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = (rem / 3600) as u32;
    let minute = ((rem % 3600) / 60) as u32;

    // Shift the epoch to 0000-03-01 for the civil-date algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, hour, minute)
}

/// Builds a valid multi-size `.ico` file entirely in memory.
///
/// The bitmap is a rounded-square Inno/Windows-style application icon using the
/// Zalo brand blue (`#0068FF`) on a soft white glyph, rendered procedurally.
fn build_icon_ico() -> Vec<u8> {
    let sizes: [u32; 5] = [16, 32, 48, 64, 256];
    let mut images: Vec<Vec<u8>> = Vec::new();

    for &s in sizes.iter() {
        images.push(render_bmp(s));
    }

    // ICONDIR (6 bytes) + ICONDIRENTRY (16 bytes each)
    let count = images.len() as u16;
    let mut out: Vec<u8> = Vec::new();

    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset: u32 = 6 + 16 * count as u32;
    for (i, img) in images.iter().enumerate() {
        let s = sizes[i];
        let w = if s >= 256 { 0u8 } else { s as u8 };
        let h = if s >= 256 { 0u8 } else { s as u8 };
        out.push(w);
        out.push(h);
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }

    for img in images.iter() {
        out.extend_from_slice(img);
    }

    out
}

/// Renders one size as a 32-bit BGRA DIB (BITMAPINFOHEADER + XOR + AND mask),
/// which is the format stored inside an `.ico` image entry.
fn render_bmp(size: u32) -> Vec<u8> {
    let n = size;
    let mut px = vec![0u8; (n * n * 4) as usize]; // BGRA, bottom-up later

    let cx = (n as f32 - 1.0) / 2.0;
    let cy = (n as f32 - 1.0) / 2.0;
    let radius = n as f32 / 2.0 - 0.5;

    for y in 0..n {
        for x in 0..n {
            // Rounded-square mask (superellipse) for a modern app tile.
            let fx = (x as f32 + 0.5 - cx) / radius;
            let fy = (y as f32 + 0.5 - cy) / radius;
            let d = fx.abs().powf(2.6) + fy.abs().powf(2.6);

            let cover = smoothstep(1.05, 0.90, d);

            // Background gradient: Zalo blue #0068FF -> slightly lighter.
            let t = (y as f32) / (n as f32);
            let (br, bg, bb) = lerp_rgb((0, 104, 255), (0, 132, 255), t);

            // Foreground white glyph: a stylized speech bubble / chat mark.
            let gx = (x as f32 + 0.5 - cx) / radius;
            let gy = (y as f32 + 0.5 - cy) / radius;

            // Rounded rectangle body of the bubble.
            let body = superellipse(gx / 0.62, gy / 0.48, 3.0);
            // Tail triangle at bottom-left.
            let tail = {
                let tx = (gx + 0.30) / 0.30;
                let ty = (gy - 0.30) / 0.30;
                if ty >= 0.0 && tx >= 0.0 && (tx + ty) <= 1.2 {
                    1.0
                } else {
                    0.0
                }
            };
            // Inner "dot" cut-outs to suggest a menu/chat.
            let cut = {
                let mut c: f32 = 0.0;
                for dx in [-0.18f32, 0.0, 0.18] {
                    let dd = ((gx - dx).powi(2) + (gy + 0.02).powi(2)).sqrt();
                    c = c.max(smoothstep(0.11, 0.055, dd));
                }
                c
            };

            let glyph = (body.max(tail) * smoothstep(1.02, 0.94, d)) * (1.0 - cut);

            // Composite: white glyph over blue tile over transparent.
            let (r, g, b) = mix_rgb((br, bg, bb), (255, 255, 255), glyph);
            let alpha = cover;

            // Edge anti-alias on the coverage; premultiply-free straight alpha.
            let idx = ((y * n + x) * 4) as usize;
            px[idx] = (b as f32 * 1.0) as u8; // B
            px[idx + 1] = (g as f32 * 1.0) as u8; // G
            px[idx + 2] = (r as f32 * 1.0) as u8; // R
            px[idx + 3] = (alpha.clamp(0.0, 1.0) * 255.0) as u8; // A
            let _ = alpha;
        }
    }

    // DIB stores rows bottom-up.
    let mut dib: Vec<u8> = Vec::new();
    let header_size: u32 = 40;
    let image_size = n * n * 4;

    dib.extend_from_slice(&header_size.to_le_bytes());
    dib.extend_from_slice(&(n as i32).to_le_bytes()); // width
    dib.extend_from_slice(&((n * 2) as i32).to_le_bytes()); // height (XOR + AND)
    dib.extend_from_slice(&1u16.to_le_bytes()); // planes
    dib.extend_from_slice(&32u16.to_le_bytes()); // bpp
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&image_size.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // XOR pixels, bottom-up.
    for y in (0..n).rev() {
        let row_start = (y * n * 4) as usize;
        dib.extend_from_slice(&px[row_start..row_start + (n * 4) as usize]);
    }

    // AND mask: 1 bit per pixel, rows padded to 32 bits, all zero for 32bpp.
    let mask_row_bytes = n.div_ceil(32) * 4;
    let mask = vec![0u8; (mask_row_bytes * n) as usize];
    dib.extend_from_slice(&mask);

    dib
}

fn superellipse(x: f32, y: f32, e: f32) -> f32 {
    let d = x.abs().powf(e) + y.abs().powf(e);
    smoothstep(1.02, 0.92, d)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * t) as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * t) as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * t) as u8,
    )
}

fn mix_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * t) as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * t) as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * t) as u8,
    )
}
