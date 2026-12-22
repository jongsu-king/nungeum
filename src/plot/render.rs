//! SVG to PNG and PDF.

use crate::error::{NgError, Result};
use resvg::{tiny_skia, usvg};
use std::sync::{Arc, OnceLock};

fn fonts() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

fn tree(svg: &str) -> Result<usvg::Tree> {
    let opt = usvg::Options { fontdb: fonts(), ..Default::default() };
    if opt.fontdb.is_empty() {
        return Err(NgError::new("render", "no fonts are installed, so text cannot be drawn").hint("install any sans-serif font, or write .svg output"));
    }
    usvg::Tree::from_str(svg, &opt).map_err(|e| NgError::new("render", format!("internal SVG error: {e}")))
}

/// PNG at `dpi`, with the resolution recorded in the file.
pub fn png(svg: &str, dpi: f64) -> Result<Vec<u8>> {
    let tree = tree(svg)?;
    let scale = (dpi / 96.0) as f32;
    let (w, h) = ((tree.size().width() * scale).round() as u32, (tree.size().height() * scale).round() as u32);
    if w as u64 * h as u64 > 200_000_000 {
        return Err(NgError::new("render", format!("a {w} × {h} pixel image is too large")).hint("lower `dpi` or the figure size"));
    }
    let mut pix = tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or_else(|| NgError::new("render", "cannot allocate the image"))?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pix.as_mut());
    let data = pix.encode_png().map_err(|e| NgError::new("render", format!("PNG encoding failed: {e}")))?;
    Ok(with_dpi(data, dpi))
}

/// Insert a pHYs chunk after IHDR (8-byte signature + 25-byte IHDR chunk).
fn with_dpi(data: Vec<u8>, dpi: f64) -> Vec<u8> {
    if data.len() < 33 || &data[12..16] != b"IHDR" {
        return data;
    }
    let ppm = (dpi / 0.0254).round() as u32;
    let mut body = b"pHYs".to_vec();
    body.extend(ppm.to_be_bytes());
    body.extend(ppm.to_be_bytes());
    body.push(1);
    let mut out = data[..33].to_vec();
    out.extend(9u32.to_be_bytes());
    out.extend(&body);
    out.extend(crc32(&body).to_be_bytes());
    out.extend(&data[33..]);
    out
}

fn crc32(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for x in b {
        c ^= *x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Vector PDF with embedded, selectable text.
pub fn pdf(svg: &str) -> Result<Vec<u8>> {
    let opt = svg2pdf::usvg::Options { fontdb: fonts(), ..Default::default() };
    let tree = svg2pdf::usvg::Tree::from_str(svg, &opt).map_err(|e| NgError::new("render", format!("internal SVG error: {e}")))?;
    svg2pdf::to_pdf(&tree, svg2pdf::ConversionOptions::default(), svg2pdf::PageOptions { dpi: 96.0 })
        .map_err(|e| NgError::new("render", format!("PDF conversion failed: {e}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc_reference() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF4_3926);
    }
}
