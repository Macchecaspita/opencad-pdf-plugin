//! The user manual: one HTML page per language, built from the same
//! translated texts as the plugin (`tr!`), then printed to
//! `docs/manual_<code>.pdf` by `scripts/manuals.ps1` with Chrome, and
//! embedded in the plugin (`PT_MANUAL`).
//!
//! Regenerate after changing the texts: `scripts/manuals.ps1`.

use crate::i18n::{self, Lang};

/// The manual of the current language, as a PDF.
pub fn pdf() -> &'static [u8] {
    match i18n::current() {
        Lang::It => include_bytes!("../docs/manual_it.pdf"),
        Lang::En => include_bytes!("../docs/manual_en.pdf"),
        Lang::Es => include_bytes!("../docs/manual_es.pdf"),
        Lang::Fr => include_bytes!("../docs/manual_fr.pdf"),
        Lang::De => include_bytes!("../docs/manual_de.pdf"),
        Lang::Pt => include_bytes!("../docs/manual_pt.pdf"),
    }
}

/// A ribbon button in the manual: icon, label, what it does.
struct Button {
    icon: &'static str,
    label: &'static str,
    text: &'static str,
}

fn b(icon: &'static str, label: &'static str, text: &'static str) -> Button {
    Button { icon, label, text }
}

fn groups() -> Vec<(&'static str, Vec<Button>)> {
    vec![
        (
            tr!("Inserisci", "Insert"),
            vec![
                b(
                    include_str!("../icons/pdf.svg"),
                    tr!("Inserisci PDF", "Insert PDF"),
                    tr!(
                        "Inserisce una pagina di un PDF: scegli file, pagina, risoluzione, aspetto (sfondo trasparente/scuro o foglio bianco) e dimensione.",
                        "Inserts a page of a PDF: choose file, page, resolution, appearance (transparent/dark viewport or white paper) and size."
                    ),
                ),
                b(
                    include_str!("../icons/hires.svg"),
                    tr!("Alta risoluzione", "High resolution"),
                    tr!(
                        "Rigenera un PDF già inserito a DPI più alti (anche solo la zona ritagliata), mantenendo posizione, scala e ritaglio.",
                        "Re-renders an already placed PDF at higher DPI (even just the clipped zone), keeping position, scale and clip."
                    ),
                ),
                b(
                    include_str!("../icons/convert.svg"),
                    tr!("Converti PDF esistenti", "Convert existing PDFs"),
                    tr!(
                        "Trasforma i PDF già nel disegno (per esempio messi con AutoCAD) in PDF del plugin, nella stessa posizione.",
                        "Turns the PDFs already in the drawing (e.g. placed with AutoCAD) into plugin PDFs, in the same place."
                    ),
                ),
                b(
                    include_str!("../icons/find.svg"),
                    tr!("Cerca PDF in cartella", "Find PDFs in folder"),
                    tr!(
                        "Come Converti, ma cerca i PDF mancanti nella cartella scelta e nelle sue sottocartelle.",
                        "Like Convert, but looks for the missing PDFs in the chosen folder and its subfolders."
                    ),
                ),
            ],
        ),
        (
            tr!("Scala e posizione", "Scale and position"),
            vec![
                b(
                    include_str!("../icons/size.svg"),
                    tr!("Scala / dimensioni", "Scale / size"),
                    tr!(
                        "Scala con un fattore che calcoli tu, o a larghezza, altezza o DPI esatti.",
                        "Scales by a factor you work out, or to an exact width, height or DPI."
                    ),
                ),
                b(
                    include_str!("../icons/resize.svg"),
                    tr!("Trascina", "Drag"),
                    tr!("Scala a occhio trascinando un angolo; l'angolo opposto resta fermo.", "Scales by eye by dragging a corner; the opposite corner stays put."),
                ),
                b(
                    include_str!("../icons/align.svg"),
                    tr!("Allinea 2 punti", "Align 2 points"),
                    tr!(
                        "Sposta, ruota e scala il PDF portando due suoi punti sui punti giusti del disegno.",
                        "Moves, turns and scales the PDF by bringing two of its points onto the right spots of the drawing."
                    ),
                ),
                b(
                    include_str!("../icons/rotate.svg"),
                    tr!("Ruota", "Rotate"),
                    tr!("Ruota con il mouse, o di un angolo esatto (Invio).", "Rotates by mouse, or by an exact angle (Enter)."),
                ),
            ],
        ),
        (
            tr!("Taglio", "Cut"),
            vec![
                b(
                    include_str!("../icons/cutline.svg"),
                    tr!("Taglia con linea", "Cut with line"),
                    tr!(
                        "Taglia lungo una linea aperta, anche spezzata, da lato a lato, e tiene la parte cliccata.",
                        "Cuts along an open line, straight or bent, from side to side, and keeps the part clicked."
                    ),
                ),
                b(
                    include_str!("../icons/splitline.svg"),
                    tr!("Separa con linea", "Split with line"),
                    tr!("Come Taglia con linea, ma le due parti diventano due PDF distinti.", "Like Cut with line, but the two parts become two separate PDFs."),
                ),
                b(
                    include_str!("../icons/clip.svg"),
                    tr!("Ritaglia", "Clip"),
                    tr!(
                        "Tiene solo l'interno di un rettangolo, di un poligono o di una polilinea chiusa.",
                        "Keeps only the inside of a rectangle, a polygon or a closed polyline."
                    ),
                ),
                b(
                    include_str!("../icons/hole.svg"),
                    tr!("Foro", "Hole"),
                    tr!("Nasconde l'interno della forma: fa un foro nel PDF.", "Hides the inside of the shape: makes a hole in the PDF."),
                ),
                b(
                    include_str!("../icons/cut.svg"),
                    tr!("Separa pezzo", "Split piece"),
                    tr!("Stacca l'interno della forma in un PDF nuovo, che puoi spostare.", "Splits the inside of the shape off into a new PDF you can move."),
                ),
                b(
                    include_str!("../icons/unclip.svg"),
                    tr!("Togli ritaglio", "Remove clip"),
                    tr!("Toglie il ritaglio: il PDF torna intero.", "Removes the clip: the whole PDF shows again."),
                ),
            ],
        ),
        (
            tr!("Qualità e ordine", "Quality and order"),
            vec![
                b(
                    include_str!("../icons/appearance.svg"),
                    tr!("Aspetto / qualità", "Appearance / quality"),
                    tr!(
                        "Regola dissolvenza, contrasto e luminosità, oppure applica sfondo scuro mantenendo i colori, rinforzo linee sottili o pulizia scansioni.",
                        "Adjusts fade, contrast and brightness, or applies dark-viewport adaptation keeping hues, thin-line boost or scan cleanup."
                    ),
                ),
                b(
                    include_str!("../icons/transp.svg"),
                    tr!("Colore trasparente", "Transparent colour"),
                    tr!(
                        "Rende trasparente un colore cliccato sul PDF (il bianco, un rosso…) con bordi sfumati senza alone, solo su quel PDF.",
                        "Makes a colour clicked on the PDF (the white, a red…) transparent with soft halo-free edges, on that PDF only."
                    ),
                ),
                b(
                    include_str!("../icons/transpoff.svg"),
                    tr!("Togli trasparenza", "Transparency off"),
                    tr!("Spegne la trasparenza del PDF scelto.", "Turns the chosen PDF's transparency off."),
                ),
                b(
                    include_str!("../icons/front.svg"),
                    tr!("Porta davanti", "Bring to front"),
                    tr!("Porta il PDF sopra gli altri oggetti.", "Brings the PDF above the other objects."),
                ),
                b(
                    include_str!("../icons/back.svg"),
                    tr!("Porta dietro", "Send behind"),
                    tr!("Manda il PDF dietro al disegno.", "Sends the PDF behind the drawing."),
                ),
            ],
        ),
        (
            "File",
            vec![
                b(
                    include_str!("../icons/list.svg"),
                    tr!("Elenco", "List"),
                    tr!("Elenca PDF e immagini con percorso, pixel, dimensioni e stato del file.", "Lists PDFs and images with path, pixels, size and file status."),
                ),
                b(
                    include_str!("../icons/purge.svg"),
                    tr!("Pulisci copie", "Clean up copies"),
                    tr!(
                        "Sposta in una sottocartella le copie trasparenti che il disegno non usa più.",
                        "Moves the transparent copies the drawing no longer uses to a subfolder."
                    ),
                ),
            ],
        ),
        (
            tr!("Aiuto", "Help"),
            vec![
                b(
                    include_str!("../icons/guide.svg"),
                    tr!("Guida", "Guide"),
                    tr!("Una guida rapida in una finestra.", "A quick guide in a dialog."),
                ),
                b(
                    include_str!("../icons/manual.svg"),
                    tr!("Manuale PDF", "PDF manual"),
                    tr!("Apre questo manuale.", "Opens this manual."),
                ),
            ],
        ),
    ]
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `**bold**` → `<b>bold</b>`, after escaping.
fn rich(s: &str) -> String {
    let e = esc(s);
    let mut out = String::new();
    for (i, part) in e.split("**").enumerate() {
        if i % 2 == 1 {
            out.push_str("<b>");
            out.push_str(part);
            out.push_str("</b>");
        } else {
            out.push_str(part);
        }
    }
    out
}

fn list(items: &[&str]) -> String {
    let mut s = String::from("<ul>");
    for i in items {
        s.push_str(&format!("<li>{}</li>", rich(i)));
    }
    s.push_str("</ul>");
    s
}

fn steps(items: &[&str]) -> String {
    let mut s = String::from("<ol>");
    for i in items {
        s.push_str(&format!("<li>{}</li>", rich(i)));
    }
    s.push_str("</ol>");
    s
}

/// The manual of the current language, as a complete HTML page.
pub fn html() -> String {
    let l = i18n::current();
    let version = env!("CARGO_PKG_VERSION");
    let title = tr!("PDF Tools — manuale d'uso", "PDF Tools — user manual");
    let mut h = String::new();
    h.push_str(&format!(
        "<!DOCTYPE html><html lang=\"{code}\"><head><meta charset=\"utf-8\"><title>{t}</title><style>{css}</style></head><body>",
        code = l.code(),
        t = esc(title),
        css = CSS
    ));

    // Cover
    h.push_str("<header>");
    h.push_str(&format!("<div class=\"logo\">{}</div>", include_str!("../icons/pdf.svg")));
    h.push_str(&format!("<div><h1>{}</h1>", esc(title)));
    h.push_str(&format!(
        "<p class=\"sub\">{}</p>",
        esc(&tr!(
            format!("Plugin per Open CAD Studio · versione {version}"),
            format!("Plugin for Open CAD Studio · version {version}")
        ))
    ));
    h.push_str("</div></header>");
    h.push_str(&format!(
        "<div class=\"warn\">{}</div>",
        rich(tr!(
            "**Progetto amatoriale**, fatto per divertimento e **non adatto all'uso professionale**. È fornito così com'è, senza alcuna garanzia: tieni sempre una copia dei tuoi disegni prima di usarlo.",
            "**Hobby project**, made for fun and **not suitable for professional use**. It is provided as is, without any warranty: always keep a copy of your drawings before using it."
        ))
    ));

    // 1. What it does
    h.push_str(&format!("<h2>1. {}</h2>", esc(tr!("A cosa serve", "What it does"))));
    h.push_str(&format!(
        "<p>{}</p>",
        rich(tr!(
            "PDF Tools aggiunge a Open CAD Studio la scheda **PDF**, per lavorare con i file PDF nei disegni DWG e DXF:",
            "PDF Tools adds the **PDF** tab to Open CAD Studio, to work with PDF files in DWG and DXF drawings:"
        ))
    ));
    h.push_str(&list(&[
        tr!(
            "**inserire** una pagina di un PDF — disegni vettoriali, testi o scansioni — in **dimensioni reali**;",
            "**insert** a page of a PDF — vector drawings, text or scans — at **real size**;"
        ),
        tr!(
            "**scalarlo** con un fattore che calcoli tu, o allinearlo a **due punti**;",
            "**scale** it by a factor you work out, or align it to **two points**;"
        ),
        tr!(
            "**tagliarlo** con una linea aperta da lato a lato, con un rettangolo o con un poligono;",
            "**cut** it with an open line from side to side, with a rectangle or with a polygon;"
        ),
        tr!(
            "rendere **trasparente un colore** (il bianco, un rosso…) **solo sul PDF scelto**, per vedere il PDF che sta sotto;",
            "make **one colour transparent** (the white, a red…) **on the chosen PDF only**, to see the PDF underneath;"
        ),
        tr!(
            "**convertire** i PDF già inseriti nel disegno con altri programmi CAD.",
            "**convert** the PDFs already placed in the drawing with other CAD programs."
        ),
    ]));

    // 2. Installation
    h.push_str(&format!("<h2>2. {}</h2>", esc(tr!("Installazione", "Installation"))));
    h.push_str(&steps(&[
        tr!(
            "In Open CAD Studio apri il **Plugin Manager**.",
            "In Open CAD Studio open the **Plugin Manager**."
        ),
        tr!(
            "Scegli **Aggiungi repository** e scrivi **Macchecaspita/opencad-pdf-plugin**.",
            "Choose **Add repository** and type **Macchecaspita/opencad-pdf-plugin**."
        ),
        tr!(
            "Installa **PDF Tools** e riavvia Open CAD Studio: compare la scheda **PDF**.",
            "Install **PDF Tools** and restart Open CAD Studio: the **PDF** tab appears."
        ),
    ]));
    h.push_str(&format!(
        "<p class=\"note\">{}</p>",
        rich(tr!(
            "La lingua segue quella di Open CAD Studio. Per sceglierne un'altra scrivi **PT_LANG** seguito dal codice della lingua (per esempio PT_LANG DE), oppure PT_LANG AUTO per tornare a quella del programma.",
            "The language follows Open CAD Studio's. To choose another one type **PT_LANG** followed by the language code (for example PT_LANG DE), or PT_LANG AUTO to go back to the program's."
        ))
    ));

    // 3. How it works
    h.push_str(&format!("<h2>3. {}</h2>", esc(tr!("Come funziona", "How it works"))));
    h.push_str(&format!(
        "<p>{}</p>",
        rich(tr!(
            "Open CAD Studio mostra immagini raster, non PDF: il plugin trasforma la pagina scelta in un'immagine PNG, salvata accanto al PDF con il nome **<nome>_p<pagina>-<n>.png**. Ogni inserimento crea un file nuovo, e ogni trasparenza una copia nuova: per questo tagli e trasparenze valgono per un solo PDF. Il PDF originale non viene mai modificato.",
            "Open CAD Studio shows raster images, not PDFs: the plugin turns the chosen page into a PNG image, saved next to the PDF as **<name>_p<page>-<n>.png**. Every insertion makes a new file, and every transparency a new copy: that is why cuts and transparency apply to one PDF only. The original PDF is never changed."
        ))
    ));
    h.push_str(&format!(
        "<p>{}</p>",
        rich(tr!(
            "Se sposti il disegno su un altro PC, porta con te anche i file PNG che stanno accanto ai PDF.",
            "If you move the drawing to another PC, take the PNG files next to the PDFs with it as well."
        ))
    ));

    // 4. The ribbon tab
    h.push_str(&format!("<h2>4. {}</h2>", esc(tr!("La scheda PDF", "The PDF tab"))));
    for (group, buttons) in groups() {
        h.push_str(&format!("<h3>{}</h3><table class=\"tools\">", esc(group)));
        for bt in buttons {
            h.push_str(&format!(
                "<tr><td class=\"ic\">{}</td><td class=\"lb\">{}</td><td>{}</td></tr>",
                bt.icon,
                esc(bt.label),
                rich(bt.text)
            ));
        }
        h.push_str("</table>");
    }

    // 5. Step by step
    h.push_str(&format!("<h2>5. {}</h2>", esc(tr!("Passo per passo", "Step by step"))));
    for (t, text) in crate::tools::guide_sections() {
        h.push_str(&format!("<div class=\"sec\"><h3>{}</h3><p>{}</p></div>", esc(t), rich(text)));
    }

    // 6. Example
    h.push_str(&format!(
        "<h2>6. {}</h2>",
        esc(tr!("Esempio: un PDF sopra l'altro", "Example: one PDF over another"))
    ));
    h.push_str(&format!(
        "<p>{}</p>",
        rich(tr!(
            "Vuoi confrontare una planimetria catastale con un rilievo, entrambi in PDF:",
            "You want to compare a cadastral plan with a survey, both as PDFs:"
        ))
    ));
    h.push_str(&steps(&[
        tr!(
            "**Inserisci PDF** per il primo file, in dimensioni reali con la sua scala (per esempio 1:200).",
            "**Insert PDF** for the first file, at real size with its scale (for example 1:200)."
        ),
        tr!(
            "**Inserisci PDF** per il secondo file, con la sua scala.",
            "**Insert PDF** for the second file, with its scale."
        ),
        tr!(
            "**Allinea 2 punti** sul secondo PDF: clicca due spigoli riconoscibili e poi gli stessi spigoli sul primo.",
            "**Align 2 points** on the second PDF: click two recognisable corners, then the same corners on the first."
        ),
        tr!(
            "**Colore trasparente** sul secondo PDF: clicca il bianco della carta. Il primo PDF non cambia.",
            "**Transparent colour** on the second PDF: click the paper's white. The first PDF does not change."
        ),
        tr!(
            "**Porta davanti** il secondo PDF: attraverso il bianco tolto si vede il primo.",
            "**Bring to front** the second PDF: the first shows through the white that was dropped."
        ),
    ]));

    // 7. Typed commands
    h.push_str(&format!("<h2>7. {}</h2>", esc(tr!("Comandi da tastiera", "Typed commands"))));
    h.push_str("<table class=\"cmds\">");
    for line in crate::commands::help_text().lines().skip(1) {
        let (c, t) = match line.split_once(": ") {
            Some((c, t)) if c.starts_with("PT_") => (c, t),
            _ => ("", line),
        };
        h.push_str(&format!("<tr><td class=\"cm\">{}</td><td>{}</td></tr>", esc(c), esc(t)));
    }
    h.push_str("</table>");

    // 8. Problems
    h.push_str(&format!("<h2>8. {}</h2>", esc(tr!("Problemi frequenti", "Common problems"))));
    for (q, a) in [
        (
            tr!("Apro un disegno e il PDF non si vede.", "I open a drawing and the PDF does not show."),
            tr!(
                "Il PDF è stato inserito con un altro programma CAD. Usa **Converti PDF esistenti**; se il file non viene trovato, **Cerca PDF in cartella**.",
                "The PDF was placed with another CAD program. Use **Convert existing PDFs**; if the file is not found, **Find PDFs in folder**."
            ),
        ),
        (
            tr!("Il PDF è sfocato quando ingrandisco.", "The PDF is blurred when I zoom in."),
            tr!(
                "Usa **Alta risoluzione** (`PT_HIRES`) per rigenerarlo a 450–600 DPI (o solo la zona ritagliata fino a 1200 DPI) senza perdere posizione né ritaglio.",
                "Use **High resolution** (`PT_HIRES`) to re-render it at 450–600 DPI (or just the clipped zone up to 1200 DPI) without losing placement or clip."
            ),
        ),
        (
            tr!("La trasparenza lascia aloni intorno alle linee.", "Transparency leaves halos around the lines."),
            tr!(
                "Inserisci il PDF con **Sfondo trasparente** oppure usa **Colore trasparente** con **Bordi sfumati senza alone** attivo.",
                "Insert the PDF with **Transparent background**, or use **Transparent colour** with **Soft edges without halo** turned on."
            ),
        ),
        (
            tr!("Ho spostato i file e le immagini mancano.", "I moved the files and the images are missing."),
            tr!(
                "Scrivi **PT_FIND** e scegli un file nella cartella dove sono ora: ogni immagine viene ricollegata.",
                "Type **PT_FIND** and pick a file in the folder where they are now: every image is relinked."
            ),
        ),
        (
            tr!("Ho sbagliato un comando.", "I made a mistake with a command."),
            tr!("Ogni comando si annulla con **Ctrl+Z**.", "Every command undoes with **Ctrl+Z**."),
        ),
    ] {
        h.push_str(&format!("<div class=\"qa\"><p class=\"q\">{}</p><p>{}</p></div>", esc(q), rich(a)));
    }

    h.push_str(&format!(
        "<footer>PDF Tools {version} · GPL-3.0 · github.com/Macchecaspita/opencad-pdf-plugin</footer></body></html>"
    ));
    h
}

const CSS: &str = r#"
@page { size: A4; margin: 16mm 16mm 18mm 16mm; }
* { box-sizing: border-box; }
body { font-family: "Segoe UI", "Noto Sans", Arial, sans-serif;
       font-size: 10.5pt; line-height: 1.5; color: #222; margin: 0; }
header { background: #2b2f36; color: #fff; border-radius: 10px; padding: 22px 26px; display: flex; align-items: center; gap: 22px; }
header .logo svg { width: 72px; height: 72px; }
header h1 { margin: 0; font-size: 22pt; line-height: 1.2; }
header .sub { margin: 6px 0 0; color: #c9ccd1; }
header > div:not(.logo) { flex: 1; }
.warn { border-inline-start: 4px solid #d4471f; background: #fbeee9; padding: 10px 14px; margin: 16px 0; border-radius: 4px; }
h2 { color: #d4471f; font-size: 15pt; margin: 22px 0 8px; border-bottom: 1px solid #e5e5e5; padding-bottom: 3px; break-after: avoid; }
h3 { font-size: 11.5pt; margin: 14px 0 6px; break-after: avoid; }
p { margin: 5px 0; }
ul, ol { margin: 5px 0; padding-inline-start: 22px; }
li { margin: 3px 0; }
.note { color: #555; font-size: 9.5pt; }
table { border-collapse: collapse; width: 100%; }
table.tools tr { break-inside: avoid; }
table.tools td { padding: 5px 8px; border-bottom: 1px solid #eee; vertical-align: middle; }
td.ic { width: 46px; }
td.ic svg { width: 34px; height: 34px; background: #2b2f36; border-radius: 7px; padding: 4px; display: block; }
td.lb { width: 30%; font-weight: 600; }
.sec { break-inside: avoid; }
table.cmds td { padding: 3px 8px; border-bottom: 1px solid #eee; vertical-align: top; font-size: 9.5pt; }
td.cm { font-family: Consolas, "Courier New", monospace; white-space: nowrap; width: 1%; color: #1f6fb4; direction: ltr; unicode-bidi: embed; }
.qa { break-inside: avoid; margin: 8px 0; }
.qa .q { font-weight: 600; }
footer { margin-top: 26px; color: #8a8a8a; font-size: 8.5pt; text-align: center; border-top: 1px solid #e5e5e5; padding-top: 6px; }
"#;

#[cfg(test)]
mod tests {
    /// Writes `docs/manual/<code>.html` for every language
    /// (`cargo test --lib write_manual_pages -- --ignored`).
    #[test]
    #[ignore]
    fn write_manual_pages() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs").join("manual");
        std::fs::create_dir_all(&dir).unwrap();
        for l in crate::i18n::ALL {
            crate::i18n::force(l);
            std::fs::write(dir.join(format!("{}.html", l.code())), super::html()).unwrap();
        }
    }
}
