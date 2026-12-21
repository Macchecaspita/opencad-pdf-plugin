//! The "PDF" and "Raster" ribbon tabs. Pure data — the host renders it.
//! Both work on the same entities (a PDF page is placed as an image), so the
//! Raster tab runs the same `PT_` commands.

use ocs_plugin_api::ribbon::{CadModule, IconKind, ModuleEvent, RibbonGroup, RibbonItem, ToolDef};


pub struct RasterModule;

fn cmd(id: &'static str, label: &'static str, svg: &'static [u8]) -> RibbonItem {
    RibbonItem::LargeTool(ToolDef {
        id,
        label,
        icon: IconKind::Svg(svg),
        event: ModuleEvent::Command(id.to_string()),
    })
}

/// A tool that opens the native file picker first; the host then dispatches
/// `"<command> <path>"` with the path's case preserved.
fn file_tool(id: &'static str, label: &'static str, svg: &'static [u8], title: &str, filter: &str, extensions: &[&str]) -> RibbonItem {
    RibbonItem::LargeTool(ToolDef {
        id,
        label,
        icon: IconKind::Svg(svg),
        event: ModuleEvent::PluginFileDialog {
            command: id.to_string(),
            title: title.to_string(),
            filter_name: filter.to_string(),
            extensions: extensions.iter().map(|e| e.to_string()).collect(),
        },
    })
}

const CLIP: &[u8] = include_bytes!("../icons/clip.svg");
const HOLE: &[u8] = include_bytes!("../icons/hole.svg");
const CUT: &[u8] = include_bytes!("../icons/cut.svg");
const POLY: &[u8] = include_bytes!("../icons/poly.svg");
const PLINE: &[u8] = include_bytes!("../icons/pline.svg");

/// A clip tool with its three outline choices: window, polygon drawn by
/// clicks, existing closed polyline. The face runs the window form.
fn clip_menu(id: &'static str, label: &'static str, icon: &'static [u8], cmds: [&'static str; 3]) -> RibbonItem {
    RibbonItem::LargeDropdown {
        id,
        label,
        icon: IconKind::Svg(icon),
        items: vec![
            (cmds[0], tr!("Rettangolo", "Rectangle"), IconKind::Svg(icon)),
            (cmds[1], tr!("Poligono", "Polygon"), IconKind::Svg(POLY)),
            (cmds[2], tr!("Da polilinea", "From polyline"), IconKind::Svg(PLINE)),
        ],
        default: cmds[0],
    }
}

/// Clip, hole, split and remove clip: the same in both tabs.
fn clip_tools() -> Vec<RibbonItem> {
    vec![
        clip_menu("PT_CLIP_MENU", tr!("Ritaglia", "Clip"), CLIP, ["PT_CLIP", "PT_CLIPPOLY", "PT_CLIPPL"]),
        clip_menu("PT_HOLE_MENU", tr!("Foro", "Hole"), HOLE, ["PT_CLIPHOLE", "PT_HOLEPOLY", "PT_HOLEPL"]),
        clip_menu("PT_CUT_MENU", tr!("Separa pezzo", "Split piece"), CUT, ["PT_CUT", "PT_CUTPOLY", "PT_CUTPL"]),
        cmd("PT_UNCLIP", tr!("Togli ritaglio", "Remove clip"), include_bytes!("../icons/unclip.svg")),
    ]
}

/// The "Raster" tab: photos, scans and maps.
pub struct ImageModule;

impl CadModule for ImageModule {
    fn id(&self) -> &'static str {
        "pdftools_raster"
    }

    fn title(&self) -> &'static str {
        "Raster"
    }

    fn ribbon_groups(&self) -> &[RibbonGroup] {
        static GROUPS: std::sync::OnceLock<Vec<RibbonGroup>> = std::sync::OnceLock::new();
        GROUPS.get_or_init(|| {
            vec![
                RibbonGroup {
                    title: tr!("Inserisci", "Insert"),
                    tools: vec![cmd("PT_IMAGE", tr!("Inserisci immagine", "Insert image"), include_bytes!("../icons/attach.svg"))],
                },
                RibbonGroup {
                    title: tr!("Scala e posizione", "Scale and position"),
                    tools: vec![
                        cmd("PT_SIZE", tr!("Scala / dimensioni", "Scale / size"), include_bytes!("../icons/size.svg")),
                        cmd("PT_RESIZE", tr!("Trascina", "Drag"), include_bytes!("../icons/resize.svg")),
                        cmd("PT_ALIGN", tr!("Allinea 2 punti", "Align 2 points"), include_bytes!("../icons/align.svg")),
                        cmd("PT_ROTATE", tr!("Ruota", "Rotate"), include_bytes!("../icons/rotate.svg")),
                    ],
                },
                RibbonGroup { title: tr!("Taglio", "Cut"), tools: clip_tools() },
                RibbonGroup {
                    title: tr!("Qualità e ordine", "Quality and order"),
                    tools: vec![
                        cmd("PT_APPEARANCE", tr!("Aspetto / qualità", "Appearance / quality"), include_bytes!("../icons/appearance.svg")),
                        cmd("PT_TRANSP", tr!("Colore trasparente", "Transparent colour"), include_bytes!("../icons/transp.svg")),
                        cmd("PT_TRANSPOFF", tr!("Togli trasparenza", "Transparency off"), include_bytes!("../icons/transpoff.svg")),
                        cmd("PT_FRONT", tr!("Porta davanti", "Bring to front"), include_bytes!("../icons/front.svg")),
                        cmd("PT_BACK", tr!("Porta dietro", "Send behind"), include_bytes!("../icons/back.svg")),
                    ],
                },
                RibbonGroup {
                    title: "File",
                    tools: vec![
                        file_tool(
                            "PT_PATH",
                            tr!("Cambia percorso", "Change path"),
                            include_bytes!("../icons/path.svg"),
                            tr!("Nuovo file per le immagini selezionate", "New file for the selected images"),
                            tr!("Immagini raster", "Raster images"),
                            crate::imgsize::EXTENSIONS,
                        ),
                        file_tool(
                            "PT_FIND",
                            tr!("Cerca in cartella", "Find in folder"),
                            include_bytes!("../icons/find.svg"),
                            tr!("Scegli un file qualsiasi nella cartella dove cercare le immagini mancanti", "Choose any file in the folder to search for missing images"),
                            tr!("Immagini raster", "Raster images"),
                            crate::imgsize::EXTENSIONS,
                        ),
                        cmd("PT_LIST", tr!("Elenco", "List"), include_bytes!("../icons/list.svg")),
                        cmd("PT_PURGE", tr!("Pulisci copie", "Clean up copies"), include_bytes!("../icons/purge.svg")),
                    ],
                },
                RibbonGroup {
                    title: tr!("Aiuto", "Help"),
                    tools: vec![cmd("PT_GUIDE", tr!("Guida", "Guide"), include_bytes!("../icons/guide.svg"))],
                },
            ]
        })
    }
}

impl CadModule for RasterModule {
    fn id(&self) -> &'static str {
        "pdftools"
    }

    fn title(&self) -> &'static str {
        "PDF"
    }

    fn ribbon_groups(&self) -> &[RibbonGroup] {
        static GROUPS: std::sync::OnceLock<Vec<RibbonGroup>> = std::sync::OnceLock::new();
        GROUPS.get_or_init(|| {
            vec![
                RibbonGroup {
                    title: tr!("Inserisci", "Insert"),
                    tools: vec![
                        cmd("PT_ATTACH", tr!("Inserisci PDF", "Insert PDF"), include_bytes!("../icons/pdf.svg")),
                        cmd("PT_HIRES", tr!("Alta risoluzione", "High resolution"), include_bytes!("../icons/hires.svg")),
                        cmd("PT_CONVERT", tr!("Converti PDF esistenti", "Convert existing PDFs"), include_bytes!("../icons/convert.svg")),
                        file_tool(
                            "PT_CONVERTFIND",
                            tr!("Cerca PDF in cartella", "Find PDFs in folder"),
                            include_bytes!("../icons/find.svg"),
                            tr!("Scegli un file qualsiasi nella cartella dove sono i PDF", "Choose any file in the folder where the PDFs are"),
                            tr!("PDF", "PDF"),
                            &["pdf"],
                        ),
                    ],
                },
                RibbonGroup {
                    title: tr!("Scala e posizione", "Scale and position"),
                    tools: vec![
                        cmd("PT_SIZE", tr!("Scala / dimensioni", "Scale / size"), include_bytes!("../icons/size.svg")),
                        cmd("PT_RESIZE", tr!("Trascina", "Drag"), include_bytes!("../icons/resize.svg")),
                        cmd("PT_ALIGN", tr!("Allinea 2 punti", "Align 2 points"), include_bytes!("../icons/align.svg")),
                        cmd("PT_ROTATE", tr!("Ruota", "Rotate"), include_bytes!("../icons/rotate.svg")),
                    ],
                },
                RibbonGroup {
                    title: tr!("Taglio", "Cut"),
                    tools: [
                        cmd("PT_CUTLINE", tr!("Taglia con linea", "Cut with line"), include_bytes!("../icons/cutline.svg")),
                        cmd("PT_SPLITLINE", tr!("Separa con linea", "Split with line"), include_bytes!("../icons/splitline.svg")),
                    ]
                    .into_iter()
                    .chain(clip_tools())
                    .collect(),
                },
                RibbonGroup {
                    title: tr!("Qualità e ordine", "Quality and order"),
                    tools: vec![
                        cmd("PT_APPEARANCE", tr!("Aspetto / qualità", "Appearance / quality"), include_bytes!("../icons/appearance.svg")),
                        cmd("PT_TRANSP", tr!("Colore trasparente", "Transparent colour"), include_bytes!("../icons/transp.svg")),
                        cmd("PT_TRANSPOFF", tr!("Togli trasparenza", "Transparency off"), include_bytes!("../icons/transpoff.svg")),
                        cmd("PT_FRONT", tr!("Porta davanti", "Bring to front"), include_bytes!("../icons/front.svg")),
                        cmd("PT_BACK", tr!("Porta dietro", "Send behind"), include_bytes!("../icons/back.svg")),
                    ],
                },
                RibbonGroup {
                    title: "File",
                    tools: vec![
                        cmd("PT_LIST", tr!("Elenco", "List"), include_bytes!("../icons/list.svg")),
                        cmd("PT_PURGE", tr!("Pulisci copie", "Clean up copies"), include_bytes!("../icons/purge.svg")),
                    ],
                },
                RibbonGroup {
                    title: tr!("Aiuto", "Help"),
                    tools: vec![
                        cmd("PT_GUIDE", tr!("Guida", "Guide"), include_bytes!("../icons/guide.svg")),
                        cmd("PT_MANUAL", tr!("Manuale PDF", "PDF manual"), include_bytes!("../icons/manual.svg")),
                    ],
                },
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every button of both tabs runs a command the plugin knows.
    #[test]
    fn every_button_has_its_command() {
        let source = include_str!("commands.rs");
        for groups in [RasterModule.ribbon_groups(), ImageModule.ribbon_groups()] {
            for item in groups.iter().flat_map(|g| &g.tools) {
                let ids: Vec<&str> = match item {
                    RibbonItem::LargeTool(t) => match &t.event {
                        ModuleEvent::Command(c) => vec![c],
                        ModuleEvent::PluginFileDialog { command, .. } => vec![command],
                        _ => panic!("unexpected event"),
                    },
                    RibbonItem::LargeDropdown { id, items, .. } => std::iter::once(*id).chain(items.iter().map(|i| i.0)).collect(),
                    _ => panic!("unexpected item"),
                };
                for id in ids {
                    assert!(id.starts_with("PT_") && source.contains(&format!("\"{id}\"")), "{id}");
                }
            }
        }
    }
}
