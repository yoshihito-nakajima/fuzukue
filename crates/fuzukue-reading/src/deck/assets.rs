use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageFormat, ImageReader};
use std::io::Cursor;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(super) struct ImageInfo {
    pub ext: &'static str,
    pub width: u32,
    pub height: u32,
}

pub(super) fn relative(path: &str) -> bool {
    path.len() <= 512
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(['.', ' '])
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_.".contains(c))
        })
        && path.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpeg" | "jpg")
        })
}

pub(super) fn decode(src: &str) -> Result<(ImageInfo, Vec<u8>)> {
    let (header, data) = src
        .split_once(',')
        .context("expected embedded PNG or JPEG")?;
    ensure!(
        data.len() <= MAX_IMAGE.div_ceil(3) * 4,
        "image exceeds 8 MiB"
    );
    let bytes = STANDARD.decode(data).context("invalid base64 image")?;
    let info = inspect(&bytes)?;
    ensure!(
        matches!(
            (header, info.ext),
            ("data:image/png;base64", "png") | ("data:image/jpeg;base64", "jpg")
        ),
        "image MIME mismatch"
    );
    Ok((info, bytes))
}

pub(super) fn embed(bytes: &[u8]) -> Result<(ImageInfo, String)> {
    let info = inspect(bytes)?;
    let mime = if info.ext == "png" { "png" } else { "jpeg" };
    let src = format!("data:image/{mime};base64,{}", STANDARD.encode(bytes));
    Ok((info, src))
}

// Only work on a validated PNG from decode(). Removing complete chunks keeps
// the pixel data and other chunks (including their CRCs) byte for byte. With
// no physical resolution, dvipdfmx uses one bp per pixel.
pub(super) fn beamer_sidecar(info: &ImageInfo, mut bytes: Vec<u8>) -> Vec<u8> {
    if info.ext == "png" {
        let (mut read, mut write) = (PNG.len(), PNG.len());
        while read < bytes.len() {
            let end = read + 12 + chunk_len(&bytes[read..]);
            if &bytes[read + 4..read + 8] != b"pHYs" {
                bytes.copy_within(read..end, write);
                write += end - read;
            }
            read = end;
        }
        bytes.truncate(write);
    }
    bytes
}

fn chunk_len(bytes: &[u8]) -> usize {
    u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize
}

// Check container framing and size before any pixel allocation. The reading
// crate enables only the JPEG decoder, so inspect the PNG chunks directly.
fn inspect(bytes: &[u8]) -> Result<ImageInfo> {
    ensure!(bytes.len() <= MAX_IMAGE, "image exceeds 8 MiB");
    let (ext, w, h) = if let Some(mut rest) = bytes.strip_prefix(PNG) {
        let number = |s: &[u8]| u32::from_be_bytes(s[..4].try_into().unwrap());
        ensure!(
            rest.len() >= 25 && &rest[..8] == b"\0\0\0\rIHDR",
            "missing PNG header"
        );
        let (w, h) = (number(&rest[8..]), number(&rest[12..]));
        rest = &rest[25..];
        let mut data = false;
        loop {
            ensure!(rest.len() >= 12, "missing PNG end");
            let len = chunk_len(rest);
            ensure!(len <= rest.len() - 12, "truncated PNG chunk");
            let kind = &rest[4..8];
            rest = &rest[len + 12..];
            ensure!(
                kind != b"IHDR" && kind != b"acTL",
                "unexpected PNG header or animation"
            );
            if kind == b"IDAT" && len > 0 {
                data = true;
            }
            if kind == b"IEND" {
                ensure!(data && len == 0 && rest.is_empty(), "invalid PNG data");
                break;
            }
        }
        ("png", w, h)
    } else {
        ensure!(
            bytes.starts_with(&[255, 216, 255]) && bytes.ends_with(&[255, 217]),
            "expected PNG or JPEG bytes"
        );
        let (w, h) =
            ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg).into_dimensions()?;
        ("jpg", w, h)
    };
    ensure!(
        w > 0 && h > 0 && w <= 8192 && h <= 8192 && w * h <= 16_777_216,
        "image exceeds dimensions or pixel limit"
    );
    Ok(ImageInfo {
        ext,
        width: w,
        height: h,
    })
}
