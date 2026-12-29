# opencad-pdf-plugin — PDF Tools per Open CAD Studio

[English](README.md) · **Italiano**

> **Progetto amatoriale, realizzato solo per divertimento.** Non è pensato per un uso
> professionale e viene fornito senza alcuna garanzia (vedi la licenza GPL-3.0):
> prima di usarlo su lavori reali, fai una copia dei tuoi disegni.
> Versione iniziale (0.x): le funzioni potrebbero cambiare. Le novità sono nel
> [registro delle modifiche](CHANGELOG.md).

Plugin per [Open CAD Studio](https://github.com/HakanSeven12/OpenCADStudio) che
aggiunge la scheda **PDF** per lavorare con i file PDF nei disegni DWG/DXF:

- **inserire** una pagina di un PDF — disegni vettoriali, testi o scansioni — scegliendo
  pagina, risoluzione (300 DPI automatici o preset 150–600 DPI) e aspetto (**sfondo
  trasparente adatto a sfondo scuro** mantenendo fedeli tutti i colori, sfondo trasparente
  originale o foglio bianco), in **dimensioni reali** (scala 1:N del disegno nel PDF), a
  schermo, per larghezza o 1 pixel = 1 unità;
- **rigenerarla ad alta risoluzione** (`PT_HIRES`, anche fino a 1200 DPI **solo sulla
  zona ritagliata**), mantenendo posizione, scala, rotazione e ritaglio;
- **scalarla** con un **fattore che calcoli tu**, oppure a larghezza, altezza o DPI
  esatti, trascinando un angolo, o allineandola a **due punti** (sposta, ruota e scala);
- **tagliarla con una linea aperta**, anche spezzata, che la attraversa **da lato a
  lato** (non serve arrivare ai bordi: viene prolungata), tenendo la parte cliccata
  oppure **separando** le due parti in due PDF distinti;
- **ritagliarla** con un **rettangolo**, un poligono o una polilinea chiusa, fare un
  foro o staccare un pezzo;
- rendere **trasparente un colore** (il bianco della carta, un rosso…) con **bordi
  sfumati senza alone**, **solo sul PDF scelto**: gli altri PDF non cambiano, anche se
  vengono dallo stesso file;
- regolarne **aspetto e qualità** (`PT_APPEARANCE`): dissolvenza (fade), contrasto e
  luminosità istantanei, più adattamento a sfondo scuro, rinforzo linee sottili e pulizia
  scansioni;
- **portarla davanti o dietro**, per vedere attraverso le parti trasparenti il PDF
  che sta sotto.

L'interfaccia è in **italiano, inglese, spagnolo, francese, tedesco o portoghese**,
secondo la lingua di Open CAD Studio (inglese per le altre).
`PT_LANG AUTO|IT|EN|ES|FR|DE|PT` forza una lingua. Nel CAD, il pulsante **Guida**
della scheda PDF mostra una breve guida, **Manuale PDF** (`PT_MANUAL`) apre il manuale
d'uso nella stessa lingua e `PT_HELP` riepiloga i comandi. I manuali sono anche in
[`docs/`](docs) (`manual_<lingua>.pdf`).

## Uso rapido

| Voglio… | Faccio… |
|---|---|
| inserire un PDF in scala vera | **Inserisci PDF**, Dimensioni reali, scala 1:N, unità; clic sul punto in basso a sinistra |
| aumentare nitidezza su un dettaglio | **Alta risoluzione** (`PT_HIRES`): rigenera la pagina o solo la zona ritagliata a 450–1200 DPI |
| attenuare il PDF o adattarlo a sfondo scuro | **Aspetto / qualità** (`PT_APPEARANCE`): dissolvenza, contrasto, sfondo scuro, rinforzo linee |
| scalarlo di un valore calcolato | **Scala / dimensioni** → Fattore di scala |
| tagliarlo con una spezzata | **Taglia con linea**: clic sul PDF, punti della linea, Invio, clic sulla parte da tenere |
| dividerlo in due | **Separa con linea**: come sopra; la parte cliccata diventa un PDF a sé |
| togliere il bianco di un solo PDF | **Colore trasparente**: clic sul PDF, clic sul bianco |
| vedere un PDF sotto l'altro | trasparenza su quello sopra, poi **Porta davanti** / **Porta dietro** |

## Come funziona

Open CAD Studio mostra le immagini raster, non i PDF: il plugin trasforma la pagina
scelta in un PNG (con [hayro](https://github.com/LaurenzV/hayro), lo stesso motore PDF
del CAD) salvato accanto al PDF come `<nome>_p<pagina>-<n>.png`. Ogni inserimento crea
un file nuovo, e ogni trasparenza ne crea una copia nuova `…_trasp-<n>.png`: per
questo ritagli e trasparenze valgono per un solo PDF. Il PDF originale non viene mai
modificato. `PT_PURGE` sposta in una sottocartella le copie che il disegno non usa più.

La risoluzione automatica usa quella della scansione quando la pagina è una scansione,
altrimenti 300 DPI; le pagine molto grandi vengono lette a una risoluzione più bassa
(al massimo 20 000 pixel per lato e 120 megapixel).

## Compilare

Serve Rust (https://rustup.rs). Dalla cartella del progetto:

```
cargo test --release
cargo build --release
```

Il risultato è `target/release/opencad_pdf_plugin.dll` (Windows),
`libopencad_pdf_plugin.so` (Linux) o `libopencad_pdf_plugin.dylib` (macOS).

## Installare

Copia la libreria compilata **e** `plugin.toml` nella cartella

- Windows: `%APPDATA%\OpenCADStudio\plugins\opencad.pdftools\`
- macOS: `~/Library/Application Support/OpenCADStudio/plugins/opencad.pdftools/`
- Linux: `~/.config/OpenCADStudio/plugins/opencad.pdftools/`

(su Windows la DLL va rinominata `opencad.pdftools-windows-x86_64.dll`) e riavvia
Open CAD Studio: compare la scheda **PDF**.

## Scheda Raster

La scheda **Raster** lavora su foto, scansioni e mappe (JPG, PNG, TIFF, BMP, GIF, WebP):

- **Inserisci immagine** (`PT_IMAGE`): a schermo, per larghezza, in dimensioni reali
  (DPI e scala 1:N) o 1 pixel = 1 unità, sul layer RASTER;
- scala, allineamento a due punti, rotazione, ritaglio, foro, separazione, trasparenza,
  aspetto e ordine: gli stessi strumenti (e comandi `PT_`) dei PDF;
- **Cambia percorso** (`PT_PATH`) e **Cerca in cartella** (`PT_FIND`): ricollegano le
  immagini il cui file è stato spostato o rinominato.

Per file world, GeoTIFF e mappe di base c'è il plugin
[Raster Tools](https://github.com/BeeBeeSix/OCS_Plugin_RasterTools) di BeeBeeSix: i comandi
hanno prefissi diversi (`RT_`), quindi i due plugin possono stare insieme.

## Scheda Plan2DXF

La scheda **Plan2DXF** trasforma un disegno architettonico (PDF vettoriale,
scansione o foto) in linee, quote e retini sui loro layer:

- **Importa disegno** (`P2D_IMPORTA`): sceglie il file e, se ha più fogli, il foglio;
- **Impara** (`P2D_IMPARA`): impara layer e stile delle quote da un disegno che hai
  corretto; **Dimentica** (`P2D_DIMENTICA`) cancella quanto imparato;
- **Scala** (`P2D_SCALA 50`, oppure `AUTO` per ricavarla dalle quote).

### Raster2DXF Metrico

**Raster2DXF Metrico** (`P2D_R2D`) è un secondo modo di importare, pensato per le
scansioni: il risultato è sempre **in metri** (1 unità = 1 m). Accetta PDF, PNG, JPG,
BMP, TIFF, WebP e GIF. Dopo la scelta del file, una finestra chiede foglio, modalità,
unità del disegno di partenza, stile delle quote (`HAWKE` o `METRICO_M`) e cosa
inserire; di solito vanno bene i valori proposti.

- **Planimetrie catastali in PDF**: la scansione dentro la cornice viene letta come una
  scansione, e la scala viene presa dalla barra «10 metri» stampata sul bordo.
- **Scala**: negli altri casi viene ricavata dalle quote lette sul disegno che
  concordano tra loro, ed è una sola per tutto il disegno. Se non bastano, usa la scala
  1:N indicata nella finestra o scritta sul foglio, quando conosce i DPI o il formato
  della carta. Se manca tutto, mette una scala provvisoria (100 pixel = 1 m) e lo scrive
  nella riga di comando: usa allora **Calibra 2 punti**.
- **Catene di quote**: se i numeri di una catena, sommati, tornano con la quota totale, con
  la catena di fronte o con la scala trovata, i muri vanno sulle misure scritte invece che
  dove cade l'inchiostro. Una catena che non torna non sposta niente.
- **Layer**: `MURI`, `SCALE`, `FINESTRE`, `PORTE`, `RETINI` (retini a linee oblique, come
  veri retini del CAD chiusi nel loro contorno), `ARREDI` (sanitari e arredi), `QUOTE`
  (legate ai muri che misurano) e `TESTI`, più `CARTIGLIO`
  per la cornice del foglio, il cartiglio e, sulle tavole quotate, titolo e linee di quota
  esterne. La divisione tra
  muri, scale, finestre e porte vale per scansioni e foto; le linee prese direttamente da
  un PDF vettoriale vanno tutte su `MURI`. Se i muri sono disegnati con tratti più grossi
  del resto, sono riconosciuti dallo spessore: porte e finestre si cercano nelle loro
  interruzioni, e assi e tratteggi vanno su `CARTIGLIO`. Se lo spessore è uno solo, i muri
  sono le coppie di linee chiuse alle estremità. Le zone ombreggiate in grigio vengono tolte
  prima della lettura e i pavimenti a piastrelle vanno su `RETINI`. Le scansioni piccole vengono
  ingrandite prima della lettura, ma una scansione più grande dà un risultato migliore.
  Le porte e le finestre trovate così sono blocchi, uno per ogni tipo uguale.
- **Quote e testi**: le quote lette che concordano con la scala diventano quote del CAD, con
  il numero scritto sul foglio; quelle con `~` davanti sono misurate, perché il numero non
  si leggeva. Le linee di quota disegnate
  non vengono ricopiate; le altre scritte diventano testi.

Alla fine la riga di comando riporta le dimensioni trovate, da dove viene la scala e
l'errore rispetto alle quote lette. Il riconoscimento può sbagliare: controlla sempre
qualche misura.

Per rifinire il disegno:

- **Fillet R=0** (`P2D_FILLET`): clic su due linee, che vengono prolungate o accorciate
  fino a incontrarsi in uno spigolo vivo. Se ne hai già selezionate due, agisce subito;
- **Chiudi angoli** (`P2D_AUTOFILLET`): chiude gli angoli a L e a T tra linee orizzontali
  e verticali distanti al massimo quanto indichi. Lavora sulle linee selezionate, su quelle
  del layer `MURI` se non selezioni niente, oppure su tutte. La distanza è in unità del
  disegno: il valore proposto, 0,15, va bene per i disegni in metri;
- **Calibra 2 punti** (`P2D_CALIBRA`): seleziona il disegno, clicca due punti e scrivi la
  loro distanza reale in metri. Senza selezione lavora sull'ultima importazione Raster2DXF
  di quel disegno. Se tra le entità ce n'è una che non si può scalare (solidi, regioni,
  layer bloccati) non modifica niente e lo dice.

### Motore e modello

Il motore è quello di [opencad-plan2dxf](https://github.com/Macchecaspita/opencad-plan2dxf),
che si usa anche nel browser e da riga di comando. Se hai il plugin Plan2DXF separato,
avvia una volta il CAD con questa versione, così ne riprende il profilo, poi disinstallalo.
Il modello che legge le scritte è di [ocrs](https://github.com/robertknight/ocrs-models),
CC BY-SA 4.0: vedi [models/LICENSE.md](models/LICENSE.md).

## Compatibilità

Compilato per Open CAD Studio **v2026.53** (Plugin API 108). Il CAD rifiuta i plugin
compilati per un'altra versione: per una versione nuova si aggiorna `rev` in
`Cargo.toml` e `api_version` in `plugin.toml`.

Basato sul codice di [Raster Tools](https://github.com/Macchecaspita/opencad-raster-plugin).
Licenza GPL-3.0.
