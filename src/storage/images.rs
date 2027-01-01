use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{BufWriter, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_PNG_SEQ: AtomicU64 = AtomicU64::new(0);

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const PNG_IEND_CHUNK: [u8; 12] = [
    0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
];

#[derive(Debug, Clone)]
pub struct SavedImage {
    pub content_hash: String,
    pub full_path: PathBuf,
    pub thumb_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub byte_size: u64,
}

/// Decode a Windows CF_DIB or CF_DIBV5 memory block into an RGBA image.
pub fn dib_to_rgba(dib: &[u8]) -> Option<RgbaImage> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || dib.len() < header_size {
        return None;
    }
    let width = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_raw = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;

    if width <= 0 || height_raw == 0 || width > 16384 || height_raw.unsigned_abs() > 16384 {
        return None;
    }
    let w = width as u32;
    let h = height_raw.unsigned_abs();
    let top_down = height_raw < 0;

    // BI_RGB = 0, BI_BITFIELDS = 3
    if compression != 0 && compression != 3 {
        return None;
    }
    if bpp != 32 && bpp != 24 {
        return None;
    }

    let mut pixel_offset = header_size;
    // For BITMAPINFOHEADER (40 bytes) with BI_BITFIELDS, 3 DWORD color masks follow header
    if header_size == 40 && compression == 3 {
        pixel_offset += 12;
    } else if colors_used > 0 && bpp <= 8 {
        pixel_offset += colors_used * 4;
    }

    let row_bytes = (w as usize * bpp as usize).div_ceil(32) * 4;
    let needed = pixel_offset.checked_add(row_bytes.checked_mul(h as usize)?)?;
    if dib.len() < needed {
        return None;
    }

    let pixels = &dib[pixel_offset..];
    let mut img: RgbaImage = ImageBuffer::new(w, h);
    let mut any_non_zero_alpha = false;

    for y in 0..h {
        let src_y = if top_down { y } else { h - 1 - y } as usize;
        let row = &pixels[src_y * row_bytes..(src_y + 1) * row_bytes];
        for x in 0..w {
            let xi = x as usize;
            let (r, g, b, a) = if bpp == 32 {
                let b = row[xi * 4];
                let g = row[xi * 4 + 1];
                let r = row[xi * 4 + 2];
                let a = row[xi * 4 + 3];
                if a != 0 {
                    any_non_zero_alpha = true;
                }
                (r, g, b, a)
            } else {
                let b = row[xi * 3];
                let g = row[xi * 3 + 1];
                let r = row[xi * 3 + 2];
                (r, g, b, 255)
            };
            img.put_pixel(x, y, Rgba([r, g, b, a]));
        }
    }

    // Many Windows apps (like Snipping Tool / GDI screenshots) write 32bpp DIBs with alpha=0 everywhere.
    if bpp == 32 && !any_non_zero_alpha {
        for px in img.pixels_mut() {
            px.0[3] = 255;
        }
    }

    Some(img)
}

/// Encode an RGBA image to Windows 32-bit bottom-up CF_DIB bytes for clipboard pasting.
pub fn rgba_to_dib(img: &RgbaImage) -> Vec<u8> {
    let w = img.width();
    let h = img.height();
    let row_bytes = (w as usize) * 4;
    let image_size = row_bytes * (h as usize);
    let mut out = vec![0u8; 40 + image_size];

    // BITMAPINFOHEADER (40 bytes)
    out[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    out[4..8].copy_from_slice(&(w as i32).to_le_bytes()); // biWidth
    out[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // biHeight (positive = bottom-up)
    out[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    out[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    out[16..20].copy_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out[20..24].copy_from_slice(&(image_size as u32).to_le_bytes()); // biSizeImage

    let raw = img.as_raw();
    if row_bytes > 0 {
        for (src_row, dst_row) in raw
            .chunks_exact(row_bytes)
            .rev()
            .zip(out[40..].chunks_exact_mut(row_bytes))
        {
            for (src, dst) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[2]; // B
                dst[1] = src[1]; // G
                dst[2] = src[0]; // R
                dst[3] = src[3]; // A
            }
        }
    }
    out
}

pub fn compute_image_hash(img: &RgbaImage) -> String {
    let mut hasher = Sha256::new();
    hasher.update(img.width().to_le_bytes());
    hasher.update(img.height().to_le_bytes());
    hasher.update(img.as_raw());
    format!("img_{:x}", hasher.finalize())
}

pub fn image_paths_for_hash(images_dir: &Path, hash_hex: &str) -> (PathBuf, PathBuf) {
    (
        images_dir.join(format!("{hash_hex}.png")),
        images_dir.join(format!("{hash_hex}_thumb.png")),
    )
}

/// Fast structural validation verifying a cached PNG is non-empty, starts with the PNG
/// signature, terminates with a valid IEND chunk, and has readable non-zero IHDR dimensions.
fn is_valid_cached_png(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = f.metadata() else {
        return false;
    };
    // Minimum valid PNG: 8-byte signature + 25-byte IHDR + >=12-byte IDAT + 12-byte IEND = 57 bytes.
    if !meta.is_file() || meta.len() < 57 {
        return false;
    }
    let mut sig = [0u8; 8];
    if f.read_exact(&mut sig).is_err() || sig != PNG_SIGNATURE {
        return false;
    }
    if f.seek(SeekFrom::End(-12)).is_err() {
        return false;
    }
    let mut iend = [0u8; 12];
    if f.read_exact(&mut iend).is_err() || iend != PNG_IEND_CHUNK {
        return false;
    }
    image::image_dimensions(path).is_ok_and(|(w, h)| w > 0 && h > 0)
}

/// Atomically writes a PNG to `target` via a unique sibling temp file + `sync_all` + `rename`.
/// Cleans up the temp file on any encoding, sync, or rename error.
fn write_png_atomic<F>(target: &Path, encode: F) -> std::io::Result<()>
where
    F: FnOnce(&mut BufWriter<fs::File>) -> image::ImageResult<()>,
{
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image.png");
    let seq = TMP_PNG_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut writer = BufWriter::new(file);
        encode(&mut writer).map_err(std::io::Error::other)?;
        let file = writer.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

/// Removes stale crash-orphaned `img_*.png.tmp*` files in `images_dir` whose base `.png`
/// filename is not currently protected by an active worker.
pub fn cleanup_stale_image_tmp_files(images_dir: &Path, protected: &HashSet<String>) -> usize {
    let Ok(entries) = fs::read_dir(images_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if let Some(tmp_idx) = lower.find(".png.tmp")
            && lower.starts_with("img_")
        {
            let rest = &lower[tmp_idx + 8..];
            if rest.is_empty() || rest.starts_with('.') {
                let base_png = &lower[..tmp_idx + 4];
                if !protected.contains(base_png) && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    removed
}

pub fn save_rgba_image_with_hash(
    img: &RgbaImage,
    images_dir: &Path,
    hash_hex: String,
) -> std::io::Result<SavedImage> {
    fs::create_dir_all(images_dir)?;
    let (full_path, thumb_path) = image_paths_for_hash(images_dir, &hash_hex);

    if !is_valid_cached_png(&full_path) {
        write_png_atomic(&full_path, |w| img.write_to(w, ImageFormat::Png))?;
    }

    if !is_valid_cached_png(&thumb_path) {
        let dyn_img = DynamicImage::ImageRgba8(img.clone());
        let thumb = dyn_img.thumbnail(200, 120);
        write_png_atomic(&thumb_path, |w| thumb.write_to(w, ImageFormat::Png))?;
    }

    let byte_size = fs::metadata(&full_path).map(|m| m.len()).unwrap_or(0);

    Ok(SavedImage {
        content_hash: hash_hex,
        full_path,
        thumb_path,
        width: img.width(),
        height: img.height(),
        byte_size,
    })
}

#[cfg(test)]
pub fn save_rgba_image(img: &RgbaImage, images_dir: &Path) -> std::io::Result<SavedImage> {
    let hash_hex = compute_image_hash(img);
    save_rgba_image_with_hash(img, images_dir, hash_hex)
}

pub fn load_png_as_dib(path: &Path) -> Option<Vec<u8>> {
    let dyn_img = image::open(path).ok()?;
    let rgba = dyn_img.to_rgba8();
    Some(rgba_to_dib(&rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_dib_rgba() {
        let mut img = RgbaImage::new(4, 3);
        img.put_pixel(0, 0, Rgba([255, 10, 20, 255]));
        img.put_pixel(3, 2, Rgba([5, 128, 240, 255]));

        let dib = rgba_to_dib(&img);
        let decoded = dib_to_rgba(&dib).expect("decode dib");
        assert_eq!(decoded.dimensions(), (4, 3));
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 10, 20, 255]);
        assert_eq!(decoded.get_pixel(3, 2).0, [5, 128, 240, 255]);
    }

    #[test]
    fn saves_pngs_atomically_heals_corrupt_cache_and_cleans_failed_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("images");

        let mut img = RgbaImage::new(32, 24);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgba([(x * 7) as u8, (y * 9) as u8, 180, 255]);
        }
        let hash = compute_image_hash(&img);
        let (full_path, thumb_path) = image_paths_for_hash(&img_dir, &hash);

        // 1. Pre-seed 0-byte full PNG and 45-byte IDAT-less corrupt thumb PNG (simulating hard kill)
        fs::create_dir_all(&img_dir).unwrap();
        fs::write(&full_path, b"").unwrap();
        let mut header_only_png = Vec::new();
        header_only_png.extend_from_slice(&PNG_SIGNATURE);
        header_only_png.extend_from_slice(&[0u8; 25]); // fake IHDR length
        header_only_png.extend_from_slice(&PNG_IEND_CHUNK);
        assert_eq!(header_only_png.len(), 45);
        fs::write(&thumb_path, &header_only_png).unwrap();
        assert!(!is_valid_cached_png(&full_path));
        assert!(!is_valid_cached_png(&thumb_path));

        // 2. Re-saving atomically heals both files and leaves zero `.tmp` leftovers
        let saved = save_rgba_image_with_hash(&img, &img_dir, hash.clone()).unwrap();
        assert_eq!(saved.full_path, full_path);
        assert_eq!(saved.thumb_path, thumb_path);
        assert!(saved.byte_size > 45);
        assert!(is_valid_cached_png(&full_path));
        assert!(is_valid_cached_png(&thumb_path));
        let decoded_full = image::open(&full_path).unwrap().to_rgba8();
        assert_eq!(decoded_full.dimensions(), (32, 24));
        assert_eq!(decoded_full.get_pixel(5, 6).0, img.get_pixel(5, 6).0);

        let leftover_tmps: Vec<_> = fs::read_dir(&img_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty(), "no .tmp files should remain after save");

        // 3. Failed atomic encode removes its temp file and preserves existing target intact
        let existing_bytes = fs::read(&full_path).unwrap();
        let fail_res = write_png_atomic(&full_path, |_| {
            Err(image::ImageError::IoError(std::io::Error::other("injected encode error")))
        });
        assert!(fail_res.is_err());
        assert_eq!(
            fs::read(&full_path).unwrap(),
            existing_bytes,
            "existing valid PNG must remain intact when atomic write fails"
        );
        let leftover_after_err: Vec<_> = fs::read_dir(&img_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(
            leftover_after_err.is_empty(),
            "failed write_png_atomic must delete its temp file"
        );

        // 4. Stale `.tmp` cleanup deletes unprotected `img_*.png.tmp*` but preserves protected & foreign files
        let stale_tmp = img_dir.join(format!("{hash}.png.tmp.99999.0"));
        let protected_tmp = img_dir.join("img_inflight.png.tmp.1234.1");
        let foreign_tmp = img_dir.join("notes.png.tmp.1");
        let unrelated_suffix = img_dir.join("img_note.png.tmpbackup.txt");
        fs::write(&stale_tmp, b"partial").unwrap();
        fs::write(&protected_tmp, b"in-flight").unwrap();
        fs::write(&foreign_tmp, b"foreign").unwrap();
        fs::write(&unrelated_suffix, b"keep").unwrap();

        let mut protected = HashSet::new();
        protected.insert("img_inflight.png".to_string());
        let removed = cleanup_stale_image_tmp_files(&img_dir, &protected);
        assert_eq!(removed, 1);
        assert!(!stale_tmp.exists());
        assert!(protected_tmp.exists(), "protected in-flight temp file must not be removed");
        assert!(foreign_tmp.exists(), "foreign temp file must not be removed");
        assert!(
            unrelated_suffix.exists(),
            "non-.png.tmp.* suffix file must not be removed"
        );
        assert!(full_path.exists(), "live valid PNG must not be removed");
    }
}
