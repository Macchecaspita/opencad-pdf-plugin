# Registro delle modifiche

Tutte le modifiche rilevanti di PDF Tools sono annotate qui.
Formato: [Keep a Changelog](https://keepachangelog.com/it/1.1.0/).
Numerazione: [Semantic Versioning](https://semver.org/lang/it/) —
le versioni `0.x.y` sono iniziali, ancora in fase di test.

Le note di ogni release su GitHub vengono prese automaticamente dalla sezione
della versione corrispondente. Scrivi le novità sotto **[Non rilasciato]**:
lo script `scripts/release.ps1` le sposta nella nuova versione al momento
del rilascio.

## [Non rilasciato]

## [0.10.0] - 2026-12-31

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.9.0.
> Il file per macOS può essere aggiunto alla release dopo quelli per Windows e Linux.
>
> **PDF Tools torna a occuparsi solo dei PDF**, come in origine. Chi usa ancora le funzioni
> raster può restare alla 0.9.0.

### Rimosso

- **Scheda Plan2DXF**, con tutti i comandi `P2D_`: Importa disegno, Impara, Dimentica, Scala,
  Raster2DXF Metrico, Fillet R=0, Chiudi angoli e Calibra 2 punti. Il motore di Plan2DXF resta
  nel progetto [opencad-plan2dxf](https://github.com/Macchecaspita/opencad-plan2dxf).
- **Scheda Raster** e il comando **Inserisci immagine** (`PT_IMAGE`).
- Il modello per la lettura delle scritte: il plugin è molto più leggero.

### Da sapere

- La scheda **PDF** e i suoi strumenti non cambiano.
- I disegni già fatti con le funzioni rimosse restano validi: muri, quote e immagini sono
  normali entità del CAD.
- `PT_PATH` e `PT_FIND`, per ricollegare i file spostati, restano come comandi da tastiera.

## [0.9.0] - 2026-12-29

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.8.0.
> Il file per macOS può essere aggiunto alla release dopo quelli per Windows e Linux.

### Aggiunto

- **Raster2DXF Metrico**: sui fogli disegnati con un solo spessore di linea i muri vengono
  riconosciuti dalla forma, cioè coppie di linee chiuse alle estremità. Porte e finestre sono
  le interruzioni tra un tratto e l'altro.
- **Raster2DXF Metrico**: le zone ombreggiate in grigio vengono tolte prima della lettura.
- **Raster2DXF Metrico**: i pavimenti a piastrelle vanno sul layer `RETINI`.
- **Raster2DXF Metrico**: il totale di una catena di quote, se non si legge, è ricavato dalla somma.

### Corretto

- **Raster2DXF Metrico**: le cifre che toccano la linea di quota non creano più tacche false
  con tante piccole quote segnate `~`.
- **Raster2DXF Metrico**: letti i numeri scritti grandi, quelli verticali che il lettore
  prendeva capovolti e gli spessori scritti sopra tratti molto corti.
- **Raster2DXF Metrico**: tolte dal disegno anche le vecchie linee delle quote più esterne.
- **Raster2DXF Metrico**: sui fogli disegnati a mano, dove ogni catena di quote ha una scala un po' diversa,
  i muri vanno sulle misure scritte e ogni quota arriva al filo del muro che misura.
- **Raster2DXF Metrico**: dopo l'importazione non resta più sullo schermo una croce blu che non si
  può selezionare.

## [0.8.0] - 2026-12-29

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.7.0.
> Il file per macOS può essere aggiunto alla release dopo quelli per Windows e Linux.

### Aggiunto

- **Raster2DXF Metrico**: porte e finestre riconosciute sulle scansioni a due penne sono
  blocchi (`PORTA_80`, `FINESTRA_120`…). Quelle uguali usano lo stesso blocco, anche se
  girate o specchiate.
- **Raster2DXF Metrico**: sanitari e arredi vanno interi sul nuovo layer `ARREDI`.
- **Raster2DXF Metrico**: le quote sono legate ai muri che misurano, dove il muro è stato
  trovato: spostando il muro la quota lo segue.

### Corretto

- **Raster2DXF Metrico**: lo stile `HAWKE` veniva creato senza la sua tacca. Ora ha il
  blocco `BLK1`, anche nei disegni dove lo stile c'era già ma incompleto.
- **Raster2DXF Metrico**: sotto le quote non restano più le linee, le tacche e i pezzi di
  numero della scansione.
- **Raster2DXF Metrico**: pilastri e canne fumarie restano riquadri puliti, senza la croce
  o la diagonale interna, che faceva sbagliare anche le finestre accanto.
- **Raster2DXF Metrico**: le facce dei muri interrotte vengono unite e gli angoli chiusi.
- **Raster2DXF Metrico**: riconosciute le finestre a due ante incernierate sul vetro.

### Modificato

- **Raster2DXF Metrico**: le catene di quote vengono verificate sommando i numeri. Se la
  somma torna con la quota totale, con la catena di fronte o con la scala trovata, i fili
  dei muri vanno esattamente sulle misure scritte e i numeri mancanti si ricavano dalla
  somma. Una catena che non torna non sposta niente.
- **Raster2DXF Metrico**: su questi fogli la scala viene dalle catene che tornano, e le
  quote che le contraddicono sono segnate `~` con la misura del disegno.
- **Raster2DXF Metrico**: se le quote del foglio vanno di 5 in 5 cm, anche porte e finestre
  prendono la larghezza tonda più vicina.

## [0.7.0] - 2026-12-29

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.6.4.
>
> Sostituisce la 1.0.0, ritirata poco dopo la pubblicazione, e ne contiene le novità: la
> numerazione riprende da 0.x perché il plugin è ancora in fase di test. Chi ha la 1.0.0
> deve scegliere la 0.7.0 a mano, perché il numero è più basso.
> Il file per macOS può essere aggiunto alla release dopo quelli per Windows e Linux.

### Aggiunto

- **Raster2DXF Metrico**: i retini a linee oblique, semplici o incrociate, diventano veri
  retini del CAD sul nuovo layer `RETINI`, ognuno chiuso nel proprio contorno.
- **Raster2DXF Metrico**: i muri pieni in nero sono letti dal loro contorno.

### Modificato

- **Raster2DXF Metrico**: sulle scansioni disegnate con due penne, una grossa per i muri e
  una sottile per il resto, i muri sono riconosciuti dallo spessore dei tratti. Escono
  dritti e interi, con gli angoli chiusi.
- **Raster2DXF Metrico**: sugli stessi fogli porte e finestre sono cercate nelle
  interruzioni dei muri, e assi, tratteggi e segni di sezione vanno su `CARTIGLIO`.
  I fogli con un solo spessore sono letti come prima.

### Corretto

- **Raster2DXF Metrico**: i muri esterni sono più completi, e i tramezzi molto più sottili
  dei muri esterni non finiscono più su `CARTIGLIO`.
- **Raster2DXF Metrico**: le porte sono riconosciute anche dall'anta aperta e dall'arco,
  se le facce del muro non si interrompono.
- **Raster2DXF Metrico**: le scansioni storte di pochi decimi di grado vengono raddrizzate.
  Prima le due facce dei muri lunghi non combaciavano e il muro usciva a pezzi.
- **Raster2DXF Metrico**: porte e finestre sono cercate anche sull'inchiostro delle due
  facce del muro. Se ne perdono meno, e una linea di sezione non divide più una finestra.
- **Raster2DXF Metrico**: tabelle e note lontane dalla casa finiscono meno spesso su `MURI`.
- **Raster2DXF Metrico**: anta e arco delle porte sono ridisegnati puliti su `PORTE` (le
  ante delle finestre su `FINESTRE`), invece che a pezzi.
- **Raster2DXF Metrico**: trovate anche le porte con la soglia marcata come il muro.
- **Raster2DXF Metrico**: un muro con una faccia sbiadita viene completato, e così i brevi
  tratti mancanti accanto a porte e finestre.
- **Raster2DXF Metrico**: i gradini sono riconosciuti dal passo regolare e vanno su `SCALE`
  con la linea di taglio, e non più su `MURI` o `PORTE`.
- **Raster2DXF Metrico**: i fondi a puntini sono tolti prima della lettura. Prima creavano
  muri e finestre falsi.
- **Raster2DXF Metrico**: i retini accanto alla casa si fermano sulla faccia del muro e non
  entrano più in porte e finestre.
- **Raster2DXF Metrico**: una scala che darebbe muri spessi metri o millimetri viene
  corretta: l'unità delle quote era letta male.
- **Raster2DXF Metrico**: le scansioni piccole (lato lungo sotto 1400 pixel) sono ingrandite
  prima della lettura. Prima lo spessore dei muri non si distingueva.
- **Raster2DXF Metrico**: i muri sono riconosciuti anche quando le linee orizzontali e
  verticali sono stampate con intensità diversa.
- **Raster2DXF Metrico**: i numeri scritti a contatto con la linea di quota vengono letti e
  danno la scala. I numeri dei locali non la decidono più.
- **Raster2DXF Metrico**: sui fogli con i muri a tratto grosso, i tratteggi obliqui vanno su
  `CARTIGLIO` o `RETINI`, e non più su `MURI`.


## [0.6.4] - 2026-12-29

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.6.1.
>
> Contiene anche le novità della 0.6.2 e della 0.6.3, che non sono state pubblicate.
> Il file per macOS può essere aggiunto alla release dopo quelli per Windows e Linux.

### Aggiunto

- **Raster2DXF Metrico**: trovata la scala, ogni numero sulle linee di quota viene riletto
  ingrandito e accettato solo se torna con la lunghezza disegnata. Le quote complete di
  una tavola scritta a mano sono molte di più.
- **Raster2DXF Metrico**: dove il numero non si legge, la quota viene misurata sul disegno
  e segnata con `~`, per esempio `~4.76`: va controllata sul foglio.

### Modificato

- **Raster2DXF Metrico**: una sola scala per tutto il disegno. I muri non vengono più
  spostati per far tornare le quote lette: la pianta conserva la forma della scansione.
- **Raster2DXF Metrico**: le quote del CAD mostrano il numero scritto sul foglio, anche
  quando il disegno originale è un po' fuori misura.
- **Raster2DXF Metrico**: sulle tavole quotate il titolo, le linee di quota esterne, la
  piega del foglio e buona parte degli assi delle porte, dei segni di sezione e dei
  tratteggi vanno sul layer `CARTIGLIO`, non più su `MURI`.

### Corretto

- **Raster2DXF Metrico**: la scala viene dalle quote che concordano tra loro, misurate
  tra le tacche disegnate. Una quota letta male non la cambia più.
- **Raster2DXF Metrico**: vengono lette anche le quote con un segno in più, come «6.05.»
  o «$4.12», e le tavole che scrivono 4.20 per i metri e 26 per i centimetri.
- **Raster2DXF Metrico**: sulle tavole quotate non vengono più riportate le scritte senza
  senso, e parole come PIANTA, PIANO e TERRA sono corrette anche se lette male.
- **Raster2DXF Metrico**: le interruzioni dei muri dove l'inchiostro continua vengono
  chiuse.
- **Raster2DXF Metrico**: lo stesso foglio dà sempre lo stesso risultato.

## [0.6.3] - 2026-12-29

Non pubblicata: le novità sono nella 0.6.4.

## [0.6.2] - 2026-12-28

Non pubblicata: le novità sono nella 0.6.4.

## [0.6.1] - 2026-12-28

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.6.0.

### Aggiunto

- **Raster2DXF Metrico**: la cornice del foglio e il cartiglio vanno sul nuovo layer
  `CARTIGLIO`, non più su `MURI`. Per nasconderli basta spegnere il layer. Se il foglio
  non ha una cornice riconoscibile non cambia niente.

### Corretto

- **Raster2DXF Metrico**: i muri obliqui non escono più spezzettati. Ogni linea inclinata
  viene seguita sull'inchiostro fino ai suoi angoli e diventa una linea sola, e le
  finestre in quei muri sono riconosciute anche se il vetro non è al centro.
- **Raster2DXF Metrico**: le planimetrie catastali in PDF, cioè una scansione dentro una
  cornice disegnata, vengono lette anche in modalità Auto. Prima usciva solo la cornice.
- **Raster2DXF Metrico**: se sul bordo del foglio c'è la barra «10 metri», la scala si
  prende da lì. È giusta anche quando il Catasto stampa il modulo rimpicciolito.
- **Raster2DXF Metrico**: i testi dei PDF non sono più spostati verso sinistra.
- **Raster2DXF Metrico**: l'importazione non si interrompe più con un errore sui fogli
  con molte scritte storte o di grandezze diverse.

## [0.6.0] - 2026-12-28

> Richiede **Open CAD Studio v2026.53** (Plugin API 108), come la 0.5.1.

### Aggiunto
- **Raster2DXF Metrico** (`P2D_R2D`), nella scheda Plan2DXF: trasforma una
  scansione, una foto o un PDF in un disegno **in metri** (1 unità = 1 m).
  Ricava la scala dalle quote scritte sul disegno, raddrizza la scansione,
  riporta muri, scale, finestre e porte sui loro layer e inserisce quote e testi
  modificabili. Una finestra permette di scegliere foglio, unità, stile delle
  quote e cosa inserire.
- **Fillet R=0** (`P2D_FILLET`): prolunga o accorcia due linee fino a formare uno
  spigolo vivo.
- **Chiudi angoli** (`P2D_AUTOFILLET`): chiude in una volta gli angoli rimasti
  aperti tra linee orizzontali e verticali, entro la distanza indicata.
- **Calibra 2 punti** (`P2D_CALIBRA`): porta il disegno in scala indicando due
  punti e la loro distanza reale in metri. Scala tutte le entità scelte oppure,
  se una non si può scalare, non modifica niente.

### Da sapere
- La distanza proposta da «Chiudi angoli» (0,15) è pensata per i disegni in metri.
  Raster2DXF Metrico lavora sempre in metri; «Importa disegno» usa i millimetri
  quando non trova la scala, o se l'ha imparato da un tuo disegno: in quel caso
  indica la distanza in millimetri (per esempio 10, il massimo).

## [0.5.1] - 2026-12-28

> Richiede **Open CAD Studio v2026.53** (Plugin API 108): con le versioni
> precedenti questa versione non si carica.

### Modificato
- Compilato per **Open CAD Studio v2026.53** (Plugin API 108). Nessun cambiamento
  nelle funzioni del plugin.

## [0.5.0] - 2026-12-21

### Aggiunto
- **Scheda Raster** per foto, scansioni e mappe (JPG, PNG, TIFF, BMP, GIF,
  WebP), con gli stessi strumenti dei PDF: scala, allineamento, rotazione,
  ritaglio, foro, separazione, trasparenza, aspetto, davanti e dietro.
- **Inserisci immagine** (`PT_IMAGE`): una finestra solo per le immagini, senza
  le scelte che riguardano i PDF; le mette sul layer RASTER.
- Pulsanti **Cambia percorso** (`PT_PATH`) e **Cerca in cartella** (`PT_FIND`),
  per ricollegare le immagini il cui file è stato spostato.

### Corretto
- In spagnolo, francese, tedesco e portoghese molti testi apparivano in inglese
  (riepilogo `PT_HELP`, alta risoluzione, aspetto, guida e manuali): ora sono
  tradotti.

## [0.4.0] - 2026-12-21

> **Plan2DXF ora fa parte di PDF Tools.** Avvia una volta il CAD con questa
> versione, poi disinstalla il plugin Plan2DXF separato: con tutti e due i
> comandi `P2D_` sarebbero doppi.

### Aggiunto
- **Scheda Plan2DXF** accanto alla scheda PDF, con gli stessi comandi del
  plugin separato (`P2D_IMPORTA`, `P2D_IMPARA`, `P2D_DIMENTICA`,
  `P2D_SCALA`): importa un disegno architettonico (PDF vettoriale o scansione)
  con muri, quote e retini sui loro layer. La scheda è in italiano. Il motore
  resta nel progetto [opencad-plan2dxf](https://github.com/Macchecaspita/opencad-plan2dxf),
  che funziona anche senza Open CAD Studio.
- Ogni release allega le licenze delle librerie contenute nel plugin.

### Corretto
- **Lettura delle scritte nelle scansioni**: il modello è dentro il plugin. Prima
  il Plugin Manager non lo installava, e i valori delle quote non si leggevano.
- Quanto imparato con «Impara» non si perde più disinstallando il plugin: sta
  nella cartella delle impostazioni di Open CAD Studio. Quello del plugin
  Plan2DXF separato viene ripreso al primo avvio.

## [0.3.1] - 2026-12-21

> Richiede **Open CAD Studio v2026.52** (Plugin API 81): con le versioni
> precedenti questa versione non si carica.

### Modificato
- Compilato per **Open CAD Studio v2026.52** (Plugin API 81). Nessun cambiamento
  nelle funzioni del plugin.

### Corretto
- Il plugin.toml pubblicato con la release riporta anche rustc_version,
  acadrust_source e wire_schema della compilazione, come chiede il Plugin
  Manager di Open CAD Studio.

## [0.3.0] - 2026-12-15

### Aggiunto
- **Sfondo trasparente nativo e adattamento a sfondo scuro** in **Inserisci PDF**
  (`PT_ATTACH`): `hayro` rasterizza direttamente su sfondo trasparente (rimuovendo
  anche eventuali sfondi bianchi opachi disegnati nel PDF) senza aloni attorno a
  linee e testi; l'opzione *"Adatta a sfondo scuro"* inverte la luminanza
  mantenendo fedeli tutte le tinte (il nero diventa bianco, rosso/blu/verde restano
  inalterati).
- **Alta risoluzione** (`PT_HIRES`, nuovo pulsante nel gruppo *Inserisci*):
  rigenera un PDF già inserito a risoluzione maggiore (es. 450–1200 DPI) mantenendo
  posizione, scala, rotazione, dissolvenza e ritaglio; sui PDF ritagliati può
  rigenerare *solo la zona visibile* per la massima nitidezza con file leggeri.
- **Aspetto / qualità** (`PT_APPEARANCE` / `PT_FADE`, nuovo pulsante nel gruppo
  *Qualità e ordine*): regolazione istantanea di **dissolvenza (fade)**,
  **contrasto** e **luminosità** (senza creare copie su disco) più filtri pixel
  opzionali (*sfondo scuro mantenendo i colori*, *rinforzo linee sottili*,
  *pulizia scansioni / auto-livelli*).
- **Trasparenza migliorata per mappe e disegni tecnici** in **Colore trasparente**
  (`PT_TRANSP`): bordi sfumati con decontaminazione vincolata al colore reale del
  tratto vicino, *edge RGB bleed* sui pixel trasparenti (elimina gli aloni chiari
  sullo sfondo scuro del CAD), preservazione dei tratteggi chiari allo zoom-out
  (evita che i fabbricati delle mappe catastali diventino macchie nere nelle mipmap
  di Open CAD Studio) e opzione *Adatta linee a sfondo scuro*.
- **`PT_TRANSPOFF` (Togli trasparenza)** ripristina ora il file originale opaco
  (o genera una copia appiattita su bianco con `alpha = 255`), restituendo una
  visualizzazione identica a quella iniziale anche allo zoom-out.
- **Preset DPI** (150 / 300 / 450 / 600 DPI o personalizzati) e opzioni *Rinforza
  linee sottili* e *Smussa scansioni* in `PT_ATTACH` e `PT_HIRES`; `PT_CONVERT`
  accetta ora anche un valore DPI opzionale (`PT_CONVERT [dpi] [cartella]`) e
  preserva la dissolvenza dell'underlay originale.

### Modificato
- Risoluzione automatica dei PDF vettoriali portata da **200 a 300 DPI** (più
  nitida allo zoom-in nell'area grafica di Open CAD Studio; le tavole molto grandi
  vengono comunque adattate automaticamente ai limiti di memoria).
- `PT_PURGE` riconosce e pulisce ora anche le copie non usate create da
  `PT_APPEARANCE` (`_enh-N`) e `PT_HIRES` (`_hires-N`).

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
