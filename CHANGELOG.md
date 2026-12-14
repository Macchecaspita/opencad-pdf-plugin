# Registro delle modifiche

Tutte le modifiche rilevanti di PDF Tools sono annotate qui.
Formato: [Keep a Changelog](https://keepachangelog.com/it/1.1.0/).
Numerazione: [Semantic Versioning](https://semver.org/lang/it/) —
`0.x.y` indica una versione iniziale, ancora in fase di test.

Le note di ogni release su GitHub vengono prese automaticamente dalla sezione
della versione corrispondente. Scrivi le novità sotto **[Non rilasciato]**:
lo script `scripts/release.ps1` le sposta nella nuova versione al momento
del rilascio.

## [Non rilasciato]

## [0.2.2] - 2026-12-14

### Modificato
- Compilato per **Open CAD Studio v2026.51** (Plugin API 66): il CAD carica solo
  i plugin compilati per la sua stessa versione, quindi la 0.2.1 non va con la
  v2026.51. Nessun cambiamento nelle funzioni del plugin.

## [0.2.1] - 2026-12-07

### Modificato
- Compilato per **Open CAD Studio v2026.49** (Plugin API 46): il CAD carica solo
  i plugin compilati per la sua stessa versione, quindi la 0.2.0 non va con la
  v2026.49. Serve Open CAD Studio v2026.49 o successiva. Nessun cambiamento nelle
  funzioni del plugin.

## [0.2.0] - 2026-12-05

### Aggiunto
- **Sei lingue**: italiano, inglese, spagnolo, francese, tedesco e portoghese,
  secondo la lingua di Open CAD Studio (inglese per le altre). `PT_LANG` accetta
  `AUTO|IT|EN|ES|FR|DE|PT`. Le traduzioni sono in `i18n/<lingua>.json`.
- **Manuale PDF** (`PT_MANUAL`, pulsante nel gruppo Aiuto): apre il manuale d'uso
  nella lingua del programma. I manuali, uno per lingua, sono in
  `docs/manual_<lingua>.pdf` e si rigenerano con `scripts/manuals.ps1`.

## [0.1.0] - 2026-12-05

### Aggiunto
- Prima versione, nata dal codice di Raster Tools 0.8.0 e compilata per Open CAD
  Studio **v2026.48** (Plugin API 33). Scheda **PDF**, comandi `PT_`.
- **Inserisci PDF** (`PT_ATTACH`): qualsiasi pagina di un PDF — disegni vettoriali,
  testi, scansioni — letta con hayro alla risoluzione scelta (0 = automatica), in
  dimensioni reali con la scala 1:N del disegno nel PDF. Ogni inserimento crea un PNG
  suo, `<nome>_p<pagina>-<n>.png`, sul layer **PDF**.
- **Taglia con linea** (`PT_CUTLINE`): taglia il PDF con una linea aperta, anche
  spezzata, disegnata a clic o già nel disegno (linea o polilinea aperta); la linea
  viene prolungata fino ai bordi e si clicca la parte da tenere.
- **Separa con linea** (`PT_SPLITLINE`): come sopra, ma le due parti diventano due PDF
  distinti.
- **Porta davanti** (`PT_FRONT`), accanto a **Porta dietro** (`PT_BACK`).
- **Converti PDF esistenti** (`PT_CONVERT`): i PDF Underlay già nel disegno (per
  esempio inseriti con AutoCAD) diventano PDF del plugin con la stessa posizione,
  scala, rotazione e ritaglio. Open CAD Studio legge il PDF di un Underlay solo dal
  percorso salvato nel DWG, e se quel percorso è relativo o di un altro PC il PDF non
  si vede; il plugin lo cerca anche nella cartella del disegno e, con **Cerca PDF in
  cartella** (`PT_CONVERTFIND`), in una cartella scelta e nelle sue sottocartelle.
  Converte anche i PDF salvati con il nome di classe **PDFREFERENCE** (usato da
  alcuni programmi CAD al posto di PDFUNDERLAY), che Open CAD Studio scarta come
  oggetti sconosciuti e non mostra: i loro dati vengono letti dal file DWG.

### Modificato rispetto a Raster Tools
- **Colore trasparente** (`PT_TRANSP`) vale **solo per il PDF scelto**: prima la
  trasparenza passava a tutte le immagini dello stesso file. Il PDF scelto viene
  sostituito da un'immagine nuova con il file trasparente, nello stesso punto
  dell'ordine di visualizzazione. Tolleranza di serie più alta (8%) per i bordi
  sfumati delle linee dei PDF; "Colora il resto con il colore del layer" spento di serie.
- Con Open CAD Studio v2026.48 un plugin non può più cambiare il file di
  un'immagine esistente: anche `PT_PATH` e `PT_FIND` creano un'immagine nuova al
  posto della vecchia.
