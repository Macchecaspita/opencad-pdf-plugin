//! A PDF page turned into pixels with hayro (the pure-Rust renderer Open CAD
//! Studio itself uses): vector drawings, text and scanned pictures alike.
//! Host-free and unit-tested.

use std::sync::Arc;

use hayro::hayro_interpret::{InterpreterSettings, TransformExt};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::{TRANSPARENT, WHITE};
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{PixmapSettings, RenderCache, RenderSettings};

/// Largest side of the rendered picture, in pixels (hayro's limit is 65535).
pub const MAX_SIDE: f64 = 20_000.0;
/// Largest rendered picture, in pixels (~ 120 megapixels = 480 MB in memory).
pub const MAX_PIXELS: f64 = 120_000_000.0;
/// Default automatic DPI for vector drawings and text (Open CAD Studio magnifies
/// raster images with nearest-neighbour filtering, so 300 DPI keeps thin lines
/// and small text sharp on zoom-in while `fit_dpi` caps huge sheets).
pub const DEFAULT_VECTOR_DPI: f64 = 300.0;

/// Options controlling how `hayro` rasterises a PDF page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderOptions {
    /// Render onto a transparent canvas instead of an opaque white sheet.
    pub transparent_bg: bool,
    /// Enable glyph hinting for crisp small text.
    pub hinting: bool,
    /// Force bilinear interpolation on embedded raster images (`false` keeps
    /// 1-bit cadastral scans razor-sharp).
    pub force_image_interpolation: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            transparent_bg: false,
            hinting: true,
            force_image_interpolation: false,
        }
    }
}

/// One rendered page (or sub-region): RGBA8 straight alpha, row 0 at the top.
pub struct Rendered {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    /// The resolution actually used (lower than asked when the page was too
    /// large for [`MAX_SIDE`] / [`MAX_PIXELS`]).
    pub dpi: f64,
    /// Page size as shown (rotation applied), in PDF points (1/72 inch).
    pub page_pt: (f64, f64),
    /// Exact normalized page region rendered: `[u0, v0, u1, v1]` in `0..=1`
    /// with `(0, 0)` at the bottom-left corner of the page (`[0, 0, 1, 1]` for
    /// a full page).
    pub region_uv: [f64; 4],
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

fn make_render_settings(opts: RenderOptions) -> RenderSettings {
    RenderSettings {
        force_image_interpolation: opts.force_image_interpolation,
        hinting: opts.hinting,
        ..Default::default()
    }
}

/// Render page `index` (0-based) at `dpi`, on white.
pub fn render_page(data: &[u8], index: usize, dpi: f64) -> Result<Rendered, String> {
    render_page_with(data, index, dpi, RenderOptions::default())
}

/// Render page `index` (0-based) at `dpi` with custom [`RenderOptions`].
pub fn render_page_with(data: &[u8], index: usize, dpi: f64, opts: RenderOptions) -> Result<Rendered, String> {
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
    let rsettings = make_render_settings(opts);
    let cache = RenderCache::new();
    let bg_color = if opts.transparent_bg { TRANSPARENT } else { WHITE };
    let pix = hayro::render(
        page,
        &cache,
        &settings,
        &rsettings,
        &PixmapSettings { x_scale: scale, y_scale: scale, bg_color },
    );
    let (w, h) = (pix.width() as u32, pix.height() as u32);
    let rgba = pix.take_rgba8(ImageAlphaType::Alpha);
    Ok(Rendered { w, h, rgba, dpi, page_pt, region_uv: [0.0, 0.0, 1.0, 1.0] })
}

/// Render only a normalized sub-region `region_uv = [u0, v0, u1, v1]` of page
/// `index` (0-based), where `(0, 0)` is the bottom-left corner of the shown
/// page and `(1, 1)` is the top-right. Allows re-rendering a clipped detail at
/// very high DPI without allocating the full page.
pub fn render_page_region(
    data: &[u8],
    index: usize,
    dpi: f64,
    region_uv: [f64; 4],
    opts: RenderOptions,
) -> Result<Rendered, String> {
    let u0 = region_uv[0].clamp(0.0, 1.0);
    let v0 = region_uv[1].clamp(0.0, 1.0);
    let u1 = region_uv[2].clamp(0.0, 1.0);
    let v1 = region_uv[3].clamp(0.0, 1.0);
    if !(u1 > u0 + 1e-6 && v1 > v0 + 1e-6) {
        return Err("regione di ritaglio vuota / empty clip region".into());
    }
    if u0 <= 1e-6 && v0 <= 1e-6 && u1 >= 1.0 - 1e-6 && v1 >= 1.0 - 1e-6 {
        return render_page_with(data, index, dpi, opts);
    }
    let pdf = open(data.to_vec())?;
    let pages = pdf.pages();
    let n = pages.len();
    let page = pages.get(index).ok_or_else(|| format!("pagina {} di {n} / page {} of {n}", index + 1, index + 1))?;
    let (pw, ph) = page.render_dimensions();
    let page_pt = (pw as f64, ph as f64);
    let region_pt = (page_pt.0 * (u1 - u0), page_pt.1 * (v1 - v0));
    let dpi = fit_dpi(region_pt, dpi);
    let scale = dpi / 72.0;
    let full_w = page_pt.0 * scale;
    let full_h = page_pt.1 * scale;
    if !(scale > 0.0) || full_w < 1.0 || full_h < 1.0 {
        return Err("pagina vuota / empty page".into());
    }
    // Pixmap coordinates have y = 0 at the top; CAD/UV has v = 0 at the bottom.
    let x0 = (u0 * full_w).floor().clamp(0.0, (full_w - 1.0).max(0.0));
    let x1 = (u1 * full_w).ceil().clamp(x0 + 1.0, full_w.ceil().max(x0 + 1.0));
    let y0 = ((1.0 - v1) * full_h).floor().clamp(0.0, (full_h - 1.0).max(0.0));
    let y1 = ((1.0 - v0) * full_h).ceil().clamp(y0 + 1.0, full_h.ceil().max(y0 + 1.0));
    let tile_w = ((x1 - x0).round() as u32).clamp(1, u16::MAX as u32) as u16;
    let tile_h = ((y1 - y0).round() as u32).clamp(1, u16::MAX as u32) as u16;

    let settings = InterpreterSettings { warning_sink: Arc::new(|_| {}), ..Default::default() };
    let rsettings = make_render_settings(opts);
    let cache = RenderCache::new();
    let transform = Affine::translate((-x0, -y0))
        * Affine::scale_non_uniform(scale, scale)
        * page.initial_transform(true).to_kurbo();
    let mut ctx = RenderContext::new(tile_w, tile_h);
    hayro::render_into(page, &cache, &settings, &rsettings, &mut ctx, transform);
    ctx.flush();

    let bg_color = if opts.transparent_bg { TRANSPARENT } else { WHITE };
    let mut pix = Pixmap::new(ctx.width(), ctx.height());
    ctx.render_with(
        &mut pix,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(bg_color),
            ..Default::default()
        },
    );
    let (w, h) = (pix.width() as u32, pix.height() as u32);
    let rgba = pix.take_rgba8(ImageAlphaType::Alpha);
    // Exact normalized UV span covered by the integer-aligned rendered tile.
    let actual_uv = [
        x0 / full_w,
        1.0 - (y0 + h as f64) / full_h,
        (x0 + w as f64) / full_w,
        1.0 - y0 / full_h,
    ];
    Ok(Rendered { w, h, rgba, dpi, page_pt, region_uv: actual_uv })
}

/// The resolution proposed when the user leaves it at 0 (automatic): the
/// scan's own resolution when the page is one big picture (a map extract),
/// else [`DEFAULT_VECTOR_DPI`] (300 DPI) for drawings and text.
pub fn auto_dpi(data: &[u8]) -> f64 {
    match crate::pdf::largest_picture(data) {
        Ok(crate::pdf::Found::Raw(p)) => p.dpi,
        Ok(crate::pdf::Found::Jpeg { dpi, .. }) => dpi,
        Err(_) => None,
    }
    .filter(|d| *d >= 72.0)
    .map(|d| d.min(600.0))
    .unwrap_or(DEFAULT_VECTOR_DPI)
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
    fn renders_transparent_background() {
        let pdf = tiny_pdf(300, 400);
        let r = render_page_with(&pdf, 0, 144.0, RenderOptions { transparent_bg: true, ..Default::default() }).unwrap();
        let px = |x: u32, y: u32| {
            let i = ((y * r.w + x) * 4) as usize;
            [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2], r.rgba[i + 3]]
        };
        // empty paper is completely transparent
        assert_eq!(px(10, 10)[3], 0);
        // vector square is opaque black
        assert_eq!(px(300, 500), [0, 0, 0, 255]);
    }

    #[test]
    fn renders_subregion_aligned_with_full_page() {
        let pdf = tiny_pdf(300, 400);
        let opts = RenderOptions { transparent_bg: true, ..Default::default() };
        // Full page at 144 DPI is 600 x 800 px. Square is x in [200..400], y(bottom) in [200..400] → v in [0.25..0.50].
        // Render region u in [0.25..0.75], v in [0.125..0.625] → x in [150..450] (w=300), y_top in [300..700] (h=400).
        let sub = render_page_region(&pdf, 0, 144.0, [0.25, 0.125, 0.75, 0.625], opts).unwrap();
        assert_eq!((sub.w, sub.h), (300, 400));
        assert!((sub.region_uv[0] - 0.25).abs() < 1e-6);
        assert!((sub.region_uv[1] - 0.125).abs() < 1e-6);
        assert!((sub.region_uv[2] - 0.75).abs() < 1e-6);
        assert!((sub.region_uv[3] - 0.625).abs() < 1e-6);
        let px = |x: u32, y: u32| {
            let i = ((y * sub.w + x) * 4) as usize;
            [sub.rgba[i], sub.rgba[i + 1], sub.rgba[i + 2], sub.rgba[i + 3]]
        };
        // Outside square inside sub-region: transparent
        assert_eq!(px(10, 10)[3], 0);
        // Inside square: full x=300 → sub x=150; full y_top=500 → sub y=200
        assert_eq!(px(150, 200), [0, 0, 0, 255]);
        // Just outside right edge of square: full x=410 → sub x=260
        assert_eq!(px(260, 200)[3], 0);
    }

    #[test]
    fn auto_dpi_for_drawings() {
        assert_eq!(auto_dpi(&tiny_pdf(100, 100)), DEFAULT_VECTOR_DPI);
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
        assert_eq!(fit_dpi((595.0, 842.0), 300.0), 300.0);
    }
}
