//! A PDF page turned into pixels with hayro (the pure-Rust renderer Open CAD
//! Studio itself uses): vector drawings, text and scanned pictures alike.
//! Host-free and unit-tested.

use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings};

/// Largest side of the rendered picture, in pixels (hayro's limit is 65535).
pub const MAX_SIDE: f64 = 20_000.0;
/// Largest rendered picture, in pixels (~ 120 megapixels = 480 MB in memory).
pub const MAX_PIXELS: f64 = 120_000_000.0;

/// One rendered page: RGBA8, row 0 at the top, on a white sheet.
pub struct Rendered {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    /// The resolution actually used (lower than asked when the page was too
    /// large for [`MAX_SIDE`] / [`MAX_PIXELS`]).
    pub dpi: f64,
    /// Page size as shown (rotation applied), in PDF points (1/72 inch).
    pub page_pt: (f64, f64),
}

fn open(data: Vec<u8>) -> Result<Pdf, String> {
    Pdf::new(data).map_err(|e| match format!("{e:?}") {
        s if s.contains("Encrypt") || s.contains("Password") => "PDF protetto da password / password-protected PDF".into(),
        s => format!("PDF non leggibile / unreadable PDF ({s})"),
    })
}

/// Number of pages of the PDF.
pub fn page_count(data: &[u8]) -> Result<usize, String> {
    Ok(open(data.to_vec())?.pages().len())
}

/// The resolution to render a `page_pt` page at, at most `dpi`, so that the
/// picture stays within [`MAX_SIDE`] and [`MAX_PIXELS`].
pub fn fit_dpi(page_pt: (f64, f64), dpi: f64) -> f64 {
    let (wi, hi) = (page_pt.0 / 72.0, page_pt.1 / 72.0);
    if wi <= 0.0 || hi <= 0.0 || dpi <= 0.0 {
        return dpi;
    }
    let by_side = MAX_SIDE / wi.max(hi);
    let by_area = (MAX_PIXELS / (wi * hi)).sqrt();
    dpi.min(by_side).min(by_area)
}

/// Render page `index` (0-based) at `dpi`, on white.
pub fn render_page(data: &[u8], index: usize, dpi: f64) -> Result<Rendered, String> {
    let pdf = open(data.to_vec())?;
    let pages = pdf.pages();
    let n = pages.len();
    let page = pages.get(index).ok_or_else(|| format!("pagina {} di {n} / page {} of {n}", index + 1, index + 1))?;
    let (pw, ph) = page.render_dimensions();
    let page_pt = (pw as f64, ph as f64);
    let dpi = fit_dpi(page_pt, dpi);
    let scale = (dpi / 72.0) as f32;
    if !(scale > 0.0) || (pw * scale) < 1.0 || (ph * scale) < 1.0 {
        return Err("pagina vuota / empty page".into());
    }
    let settings = InterpreterSettings { warning_sink: Arc::new(|_| {}), ..Default::default() };
    let cache = RenderCache::new();
    let pix = hayro::render(
        page,
        &cache,
        &settings,
        &RenderSettings::default(),
        &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
    );
    let (w, h) = (pix.width() as u32, pix.height() as u32);
    let rgba = pix.take_rgba8(ImageAlphaType::Alpha);
    Ok(Rendered { w, h, rgba, dpi, page_pt })
}

/// The resolution proposed when the user leaves it at 0 (automatic): the
/// scan's own resolution when the page is one big picture (a map extract),
/// else 200 DPI for drawings and text.
pub fn auto_dpi(data: &[u8]) -> f64 {
    match crate::pdf::largest_picture(data) {
        Ok(crate::pdf::Found::Raw(p)) => p.dpi,
        Ok(crate::pdf::Found::Jpeg { dpi, .. }) => dpi,
        Err(_) => None,
    }
    .filter(|d| *d >= 72.0)
    .map(|d| d.min(600.0))
    .unwrap_or(200.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page PDF, `w`×`h` points, with a filled black square
    /// (100..200, 100..200) drawn as vectors.
    pub(crate) fn tiny_pdf(w: u32, h: u32) -> Vec<u8> {
        let content = b"0 0 0 rg 100 100 100 100 re f";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 4 0 R /Resources << >> >>"),
            format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), std::str::from_utf8(content).unwrap()),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    #[test]
    fn renders_vector_page() {
        let pdf = tiny_pdf(300, 400);
        assert_eq!(page_count(&pdf).unwrap(), 1);
        let r = render_page(&pdf, 0, 144.0).unwrap();
        assert_eq!((r.w, r.h), (600, 800));
        assert_eq!(r.page_pt, (300.0, 400.0));
        let px = |x: u32, y: u32| {
            let i = ((y * r.w + x) * 4) as usize;
            [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2], r.rgba[i + 3]]
        };
        // white paper, opaque
        assert_eq!(px(10, 10), [255, 255, 255, 255]);
        // the square: PDF y=150 → 250 pt from the top → row 500 at 2 px/pt
        assert_eq!(px(300, 500), [0, 0, 0, 255]);
        assert!(render_page(&pdf, 1, 72.0).is_err());
    }

    #[test]
    fn auto_dpi_for_drawings() {
        assert_eq!(auto_dpi(&tiny_pdf(100, 100)), 200.0);
    }

    #[test]
    fn huge_pages_get_a_lower_resolution() {
        // A0 at 600 DPI would be 19866 × 28087 px
        let a0 = (2384.0, 3370.0);
        let d = fit_dpi(a0, 600.0);
        assert!(d < 600.0);
        let (w, h) = (a0.0 / 72.0 * d, a0.1 / 72.0 * d);
        assert!(w <= MAX_SIDE + 1.0 && h <= MAX_SIDE + 1.0);
        assert!(w * h <= MAX_PIXELS * 1.001);
        assert_eq!(fit_dpi((595.0, 842.0), 200.0), 200.0);
    }
}
