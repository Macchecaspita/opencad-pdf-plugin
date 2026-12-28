# opencad-pdf-plugin — PDF Tools for Open CAD Studio

**English** · [Italiano](README.it.md)

> **Hobby project, made just for fun.** It is not intended for professional use
> and comes with no warranty (see the GPL-3.0 licence): keep a copy of your
> drawings before using it on real work. Early version (0.x): features may
> change. What's new is in the [changelog](CHANGELOG.md) (in Italian).

A plugin for [Open CAD Studio](https://github.com/HakanSeven12/OpenCADStudio)
that adds a **PDF** ribbon tab for PDF files in DWG/DXF drawings:

- **insert** a PDF page — vector drawings, text or scans — choosing the page,
  resolution (300 DPI automatic or 150–600 DPI presets) and appearance (**transparent
  background adapted for a dark viewport** keeping all hues true, transparent original,
  or white paper), at **real size** (the drawing's 1:N scale in the PDF), on screen,
  by width or 1 pixel = 1 unit;
- **re-render at high resolution** (`PT_HIRES`, up to 1200 DPI **on the clipped zone
  only**), keeping position, scale, rotation and clip;
- **scale** it by a **factor you work out**, or to an exact width, height or DPI,
  by dragging a corner, or by aligning it to **two points** (move, turn, scale);
- **cut it along an open line**, straight or bent, running **from side to side**
  (it need not reach the edges: it is extended), keeping the part clicked or
  **splitting** the two parts into two separate PDFs;
- **clip** it with a **rectangle**, a polygon or a closed polyline, cut a hole or
  split a piece off;
- make **one colour transparent** (the paper's white, a red…) with **soft halo-free
  edges**, **on the chosen PDF only**: other PDFs do not change, even when they come
  from the same file;
- adjust **appearance and quality** (`PT_APPEARANCE`): instant fade, contrast and
  brightness, plus dark-viewport colour adaptation, thin-line boost and scan cleanup;
- **bring it to the front or send it behind**, to see the PDF below through the
  transparent parts.

The interface is in **Italian, English, Spanish, French, German or Portuguese**,
following Open CAD Studio's language (English for any other).
`PT_LANG AUTO|IT|EN|ES|FR|DE|PT` forces a language. In the CAD, the **Guide** button
on the PDF tab shows a short guide, **PDF manual** (`PT_MANUAL`) opens the user manual
in the same language, and `PT_HELP` lists the commands. The manuals are also in
[`docs/`](docs) (`manual_<language>.pdf`).

## How it works

Open CAD Studio shows raster images, not PDFs: the plugin turns the chosen page into
a PNG (with [hayro](https://github.com/LaurenzV/hayro), the CAD's own PDF renderer)
saved next to the PDF as `<name>_p<page>-<n>.png`. Every insertion makes a new
file, and every transparency a new copy `…_trasp-<n>.png`: that is why clips and
transparency apply to one PDF only. The original PDF is never changed. `PT_PURGE`
moves copies the drawing no longer uses into a subfolder.

## Build

```
cargo test --release
cargo build --release
```

## Install

Copy the built library **and** `plugin.toml` to
`%APPDATA%\OpenCADStudio\plugins\opencad.pdftools\` (Windows; rename the DLL
`opencad.pdftools-windows-x86_64.dll`),
`~/Library/Application Support/OpenCADStudio/plugins/opencad.pdftools/` (macOS) or
`~/.config/OpenCADStudio/plugins/opencad.pdftools/` (Linux), and restart Open CAD
Studio.

## Raster tab

The **Raster** tab works on photos, scans and maps (JPG, PNG, TIFF, BMP, GIF, WebP):

- **Insert image** (`PT_IMAGE`): on screen, by width, at real size (DPI and scale 1:N) or
  1 pixel = 1 unit, on layer RASTER;
- scale, two-point alignment, rotation, clip, hole, split, transparency, appearance and
  order: the same tools (and `PT_` commands) as for PDFs;
- **Change path** (`PT_PATH`) and **Find in folder** (`PT_FIND`): relink images whose file
  was moved or renamed.

For world files, GeoTIFF and base maps see
[Raster Tools](https://github.com/BeeBeeSix/OCS_Plugin_RasterTools) by BeeBeeSix: its commands
have another prefix (`RT_`), so the two plugins can be installed together.

## Plan2DXF tab

The **Plan2DXF** tab (in Italian) turns an architectural drawing (vector PDF,
scan or photo) into lines, dimensions and hatches on their own layers:

- **Importa disegno** (`P2D_IMPORTA`): choose the file and, if it has several, the sheet;
- **Impara** (`P2D_IMPARA`): learns layers and dimension style from a drawing you
  corrected; **Dimentica** (`P2D_DIMENTICA`) forgets them;
- **Scala** (`P2D_SCALA 50`, or `AUTO` to find it from the dimensions).

The engine is [opencad-plan2dxf](https://github.com/Macchecaspita/opencad-plan2dxf),
which also works in the browser and from the command line. If you have the separate
Plan2DXF plugin, start the CAD once with this version, so that it takes over what was
learnt, then uninstall it. The model that reads the words is by
[ocrs](https://github.com/robertknight/ocrs-models), CC BY-SA 4.0: see
[models/LICENSE.md](models/LICENSE.md).

## Compatibility

Built for Open CAD Studio **v2026.53** (Plugin API 108). Based on the code of
[Raster Tools](https://github.com/Macchecaspita/opencad-raster-plugin). GPL-3.0.
