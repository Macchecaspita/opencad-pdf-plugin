//! PDF Tools — an external Open CAD Studio add-on for raster images
//! (GIF, JPG, PNG, BMP, TIFF, WebP) referenced by a drawing.
//!
//! * rectangular clip: keep a window, cut a hole, or split a piece off into
//!   its own image entity;
//! * resize: by dragging a corner, or by typed width / height / factor / DPI;
//! * relink: change the file on disk an image points to, or find moved
//!   files in a folder;
//! * list every image with its path, pixel size and whether the file exists.
//!
//! The crate depends only on `ocs_plugin_api` (with the `host` feature), whose
//! re-exported `codec` is the host's entity model, so plugin and host share
//! one set of types. Geometry ([`geom`]) and image-header parsing
//! ([`imgsize`]) are host-free and unit-tested on their own; [`commands`] and
//! [`tools`] are the glue to the host.

use ocs_plugin_api::host::{BuiltinPlugin, HostApi};
use ocs_plugin_api::manifest::{ApiVersion, PluginManifest};
use ocs_plugin_api::ribbon::{CadModule, RibbonTab};

#[macro_use]
pub mod i18n;
pub mod commands;
pub mod diag;
pub mod geom;
pub mod pdf;
pub mod imgsize;
pub mod manual;
pub mod pixels;
pub mod plan2dxf;
pub mod raster2dxf;
pub mod render;
mod ribbon;
pub mod tools;

/// Reverse-DNS plugin id; also the folder name under `plugins/`.
pub const PLUGIN_ID: &str = "opencad.pdftools";

// Keep in sync with plugin.toml (the version comes from Cargo.toml).
static MANIFEST: PluginManifest = PluginManifest {
    id: PLUGIN_ID,
    name: "PDF Tools",
    version: env!("CARGO_PKG_VERSION"),
    description: "PDF pages as images: insert, scale, clip, one colour transparent, order. \
                  The Raster tab does the same with photos, scans and maps. In its own tab, Plan2DXF + Raster2DXF Metrico turns architectural drawings (vector PDFs or scans) into \
                  rectified metric lines, circles, dimensions and hatches on their own layers.",
    api_version: ApiVersion::CURRENT,
    ribbon_order: 61,
    xdata_apps: &[],
    command_prefixes: &["PT_", "P2D_"],
};

struct PdfToolsPlugin;

impl BuiltinPlugin for PdfToolsPlugin {
    fn manifest(&self) -> &'static PluginManifest {
        &MANIFEST
    }

    fn ribbon(&self) -> Box<dyn CadModule> {
        Box::new(ribbon::RasterModule)
    }

    /// The Raster and Plan2DXF tabs, beside the PDF one.
    fn ribbon_tabs(&self) -> Vec<RibbonTab> {
        plan2dxf::adopt_old_profile();
        vec![
            RibbonTab { module: Box::new(ribbon::ImageModule), contextual: None },
            RibbonTab { module: Box::new(plan2dxf::Plan2DxfModule), contextual: None },
        ]
    }

    fn dispatch(&self, host: &mut dyn HostApi, cmd: &str) -> bool {
        diag::install_panic_hook();
        let handled = commands::handle(host, cmd) || plan2dxf::handle(host, cmd.trim());
        if handled {
            diag::log(&format!("dispatch {cmd:?}"));
        }
        handled
    }
}

ocs_plugin_api::export_plugin!(PdfToolsPlugin);
