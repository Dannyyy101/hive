# Typst-Kompilierung in Hive (`compile` & `watch`)

Dieses Dokument beschreibt, wie Hive Text nach Typst kompilieren kann – einmalig
(wie `typst compile`) und fortlaufend bei Änderungen (wie `typst watch`). Grundlage
ist der Quellcode der Typst-CLI (`crates/typst-cli`, Stand `main` @ `695ff9b`,
2026-12-03; Workspace-Version 0.15.1 = aktuelle Version auf crates.io).

> **Stand der Umsetzung.** Dies ist das Planungsdokument; der Code weicht in
> Namen und Aufteilung ab:
>
> | Plan                       | Umgesetzt                                                                 |
> | -------------------------- | ------------------------------------------------------------------------- |
> | `HiveWorld`, `HiveFiles`   | `PreviewWorld`, `Files` in `crates/typst-gpui/src/world.rs`               |
> | `src/typst/watch.rs`       | Compile-Thread: `crates/typst-gpui/src/service.rs`                        |
> | Watcher (Phase 2, `notify`) | `src/watcher.rs` beobachtet den ganzen Arbeitsordner (nicht nur `world.dependencies()`); `Hive::on_disk_changes` stößt `Preview::recompile` an |
> | `SetWatching(bool)`        | gibt es nicht: die Vorschau kompiliert immer bei Änderungen               |
> | PDF-Export                 | noch nicht umgesetzt                                                      |

---

## 1. Wie die Typst-CLI aufgebaut ist

Die CLI ist eine dünne Schicht über Bibliotheks-Crates. Fast alles, was wir
brauchen, liegt in **`typst`** (Compiler) und **`typst-kit`** (Bausteine für
Integrationen: Dateien, Fonts, Pakete, Watcher). Die CLI-Crate selbst ist **nicht**
als Bibliothek gedacht – wir übernehmen ihre Struktur, nicht ihren Code als
Abhängigkeit.

| CLI-Datei     | Aufgabe                                                                                 | Relevanz für Hive                         |
| ------------- | --------------------------------------------------------------------------------------- | ----------------------------------------- |
| `world.rs`    | `SystemWorld`: implementiert `typst::World` (Quellen, Dateien, Fonts, Pakete, Datum)    | **Kern** – wird als `HiveWorld` nachgebaut |
| `compile.rs`  | `compile_once`: `typst::compile` → Export (PDF/PNG/SVG/HTML) → Diagnosen                | **Kern** – Export- und Fehlerlogik         |
| `watch.rs`    | Schleife: kompilieren → Abhängigkeiten beobachten → warten → `reset()` → neu kompilieren | **Kern** – Watch-Modus                     |
| `fonts.rs`    | `discover_fonts`: System-, eingebettete und Zusatz-Fonts sammeln                         | übernehmen                                 |
| `packages.rs` | `SystemPackages` aus Daten-/Cache-Verzeichnis + Typst Universe                           | übernehmen                                 |
| `download.rs` | `SystemDownloader` mit Fortschrittsanzeige im Terminal                                   | ohne Terminal-Ausgabe übernehmen           |
| `args.rs`     | clap-Argumente (`CompileArgs`, `WatchCommand`, …)                                        | nicht nötig – eigene Config-Struct         |
| `terminal.rs` | Terminal-Ausgabe, Bildschirm löschen                                                     | nicht nötig – Ausgabe geht in die GUI      |

### 1.1 Der Compile-Pfad (`compile.rs`)

```text
CompileConfig::new(args)        Ausgabeformat aus Endung ableiten, PDF-Optionen, …
SystemWorld::new(input, …)      Projekt-Root, Main-Datei, Fonts (lazy), Pakete
compile_once(world, config)
 └─ typst::compile::<PagedDocument>(&world)  -> Warned { output: Result<Doc, Errors>, warnings }
 └─ typst_pdf::pdf(&doc, &PdfOptions)        -> Vec<u8>  -> Datei schreiben
    (oder typst_render::render / typst_svg::svg pro Seite, typst_html::html)
 └─ Diagnosen ausgeben (typst_kit::diagnostics::emit)
```

Wichtig: `typst::compile` liefert **immer** Warnungen mit, auch im Erfolgsfall,
und bei Fehlern eine Liste von `SourceDiagnostic` (Schwere, Span, Nachricht,
Hints, Trace).

### 1.2 Der Watch-Pfad (`watch.rs`)

```rust
let mut watcher = Watcher::new(Some(output.clone()))?;   // Output-Datei ignorieren
let mut world   = SystemWorld::new(...)?;                // ggf. warten, bis Input existiert
world.scan_fonts();                                      // Fonts vorab scannen
compile_once(&mut world, &mut config)?;

loop {
    watcher.update(world.dependencies())?;  // genau die Dateien der letzten Kompilierung beobachten
    watcher.wait()?;                        // blockiert bis zu einer relevanten Änderung
    world.reset();                          // Dateien als veraltet markieren
    compile_once(&mut world, &mut config)?; // inkrementell neu kompilieren
    comemo::evict(10);                      // Memo-Cache begrenzen
}
```

Die drei Mechanismen, die das schnell machen:

1. **`FileStore::dependencies()`** (typst-kit) – merkt sich jede Datei, die der
   Compiler seit dem letzten `reset()` angefragt hat (`.typ`, Bilder, Daten,
   Paketdateien). Nur diese werden beobachtet.
2. **`FileStore::reset()`** – lädt Dateien beim nächsten Zugriff neu, *editiert
   aber bestehende `Source`s in-place*. Dadurch kann der Compiler unveränderte
   Teile wiederverwenden.
3. **`comemo`** – Typsts Memoisierung. Unveränderte Teilergebnisse werden aus dem
   Cache geholt; `comemo::evict(10)` wirft Einträge weg, die 10 Durchläufe lang
   nicht benutzt wurden.

`typst_kit::watcher::Watcher` (auf `notify` 8 aufgebaut) bündelt Ereignisse
(100 ms Batch, max. 500 ms), ignoriert Metadaten-/Zugriffsereignisse und die
eigene Output-Datei und pollt alle 300 ms nach Dateien, die noch nicht existieren.

---

## 2. Abhängigkeiten für Hive

Geprüft: `gpui 0.2.2` und `typst 0.15.1` lösen gemeinsam ohne Konflikte auf
(`cargo update` in einer Kopie des Projekts; ein vollständiger Build wurde noch
nicht gemacht). Typst braucht Rust ≥ 1.92, Hive pinnt 1.100.

```toml
[dependencies]
gpui = "0.2.2"

typst        = "0.15.1"   # Compiler, World-Trait, Diagnosen
typst-layout = "0.15.1"   # PagedDocument, Page
typst-pdf    = "0.15.1"   # PDF-Export
typst-render = "0.15.1"   # PNG/Pixmap für die Vorschau
# optional: typst-svg, typst-html
comemo       = "0.5"      # comemo::evict

[dependencies.typst-kit]
version = "0.15.1"
default-features = false
features = [
    "embedded-fonts",     # Typsts Standardfonts im Binary (läuft auch ohne Systemfonts)
    "scan-fonts",         # Systemfonts + eigene Font-Ordner
    "system-packages",    # @preview-Pakete aus Cache/Datenverzeichnis
    "system-downloader",  # Pakete aus Typst Universe laden (unter Windows: schannel, kein OpenSSL)
    "datetime",           # datetime.today()
    "watcher",            # typst_kit::watcher::Watcher
]
```

`emit-diagnostics`, `timer` und `http-server` brauchen wir nicht: Diagnosen
werden in der GUI dargestellt, nicht im Terminal (Release-Builds haben wegen
`windows_subsystem = "windows"` ohnehin keine Konsole).

---

## 3. Architektur in Hive

```text
 ┌──────────────── GPUI (Main-Thread) ────────────────┐
 │ Editor-View  ──(Text geändert)──┐                   │
 │ Vorschau-View  ◄──(Seiten)──┐   │                   │
 │ Statusleiste/Diagnosen ◄──┐ │   │                   │
 └───────────────────────────┼─┼───┼───────────────────┘
                     Events  │ │   │ Kommandos
                   (channel) │ │   ▼ (channel)
 ┌───────────────── Compile-Thread ───────────────────┐
 │ HiveWorld (FileStore + Overlay, Fonts, Pakete)     │
 │ loop { Kommando/FS-Event → reset → compile → export }│
 └────────────────────────▲───────────────────────────┘
                          │ FsChanged
 ┌──────── Datei-Watcher (notify) ────────┐
 │ beobachtet world.dependencies()        │
 └────────────────────────────────────────┘
```

**Kompilieren läuft nie auf dem UI-Thread.** Gründe: Font-Scan (je nach System
hunderte ms bis Sekunden), Paket-Downloads (Netzwerk, blockierend) und große
Dokumente. Ein eigener, langlebiger Thread besitzt die `HiveWorld`, damit
Cache-Zustand (`FileStore`, `comemo`) über Kompilierungen erhalten bleibt.

### 3.1 Neue Module

| Pfad                       | Inhalt                                                                                |
| -------------------------- | ------------------------------------------------------------------------------------- |
| `src/typst/mod.rs`         | öffentliche API: `CompileService`, `Command`, `Event`                                  |
| `src/typst/world.rs`       | `HiveWorld` + `HiveFiles` (Nachbau von `SystemWorld`, plus In-Memory-Overlay)          |
| `src/typst/compile.rs`     | `compile_once`: kompilieren, exportieren, Diagnosen in GUI-taugliche Form umwandeln    |
| `src/typst/watch.rs`       | Compile-Thread-Schleife + Watcher                                                      |
| `src/typst/fonts.rs`       | einmaliger Font-Scan, als `Arc` geteilt                                                |

### 3.2 `HiveWorld` – Nachbau von `SystemWorld`

Im Unterschied zur CLI braucht Hive:

- **kein `&'static WorldArgs`** – die CLI hält ihre Argumente in einem globalen
  `static`; wir übergeben eine eigene, besessene `ProjectConfig` (Root, Main-Datei,
  Font-Pfade, `sys.inputs`).
- **ein Overlay für ungespeicherten Editor-Text.** „Text zu Typst kompilieren“
  heißt in einem Editor: kompilieren, was im Puffer steht, nicht was auf der
  Platte liegt. Der `FileLoader` schaut zuerst ins Overlay, dann auf die Platte.
- **geteilte Fonts** – einmal scannen, als `Arc<FontStore>` an jede World geben
  (z. B. beim Projektwechsel).

```rust
// Skizze – Signaturen wie in typst 0.15.1 / typst-kit 0.15.1
use std::collections::HashMap;
use std::sync::Arc;
use typst::diag::FileResult;
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_kit::datetime::Time;
use typst_kit::files::{FileLoader, FileStore, FsRoot};
use typst_kit::fonts::FontStore;
use typst_kit::packages::SystemPackages;

pub struct HiveWorld {
    library: LazyHash<Library>,
    fonts: Arc<FontStore>,
    files: FileStore<HiveFiles>,
    now: Time,
}

struct HiveFiles {
    main: FileId,
    project: FsRoot,
    packages: SystemPackages,
    /// Ungespeicherter Editor-Inhalt hat Vorrang vor der Platte.
    overlays: HashMap<FileId, Bytes>,
}

impl FileLoader for HiveFiles {
    fn load(&self, id: FileId) -> FileResult<Bytes> {
        if let Some(bytes) = self.overlays.get(&id) {
            return Ok(bytes.clone());
        }
        match id.root() {
            VirtualRoot::Project => self.project.load(id.vpath()),
            VirtualRoot::Package(spec) => self.packages.obtain(spec)?.load(id.vpath()),
        }
    }
}

impl HiveWorld {
    /// Editor-Text setzen. Danach reset(), damit der Store neu lädt
    /// (Sources werden dabei in-place editiert → inkrementell).
    pub fn set_overlay(&mut self, id: FileId, text: String) {
        self.files.loader_mut().overlays.insert(id, Bytes::from_string(text));
    }

    pub fn reset(&mut self) {
        self.files.reset();
        self.now.reset();
    }

    pub fn dependencies(&mut self) -> impl Iterator<Item = std::path::PathBuf> + '_ {
        let (loader, deps) = self.files.dependencies();
        deps.filter_map(|id| loader.resolve(id).ok()) // resolve() wie in SystemFiles
    }
}

impl World for HiveWorld {
    fn library(&self) -> &LazyHash<Library> { &self.library }
    fn book(&self) -> &LazyHash<FontBook> { self.fonts.book() }
    fn main(&self) -> FileId { self.files.loader().main }
    fn source(&self, id: FileId) -> FileResult<Source> { self.files.source(id) }
    fn file(&self, id: FileId) -> FileResult<Bytes> { self.files.file(id) }
    fn font(&self, index: usize) -> Option<Font> { self.fonts.font(index) }
    fn today(&self, offset: Option<Duration>) -> Option<Datetime> { self.now.today(offset) }
}
```

Konstruktion wie in `world.rs` der CLI:

- `Library::builder([typst_pdf::FORMAT, typst_render::FORMAT, …]).with_inputs(dict).build()`
  – nur die Formate registrieren, die Hive exportiert.
- Root = Projektordner (oder Ordner der Main-Datei); Main-ID über
  `RootedPath::new(VirtualRoot::Project, VirtualPath::virtualize(&root, &path)?).intern()`.
- Pakete wie in `packages.rs`: `SystemPackages::from_parts(FsPackages::system_data(), FsPackages::system_cache(), UniversePackages::new(SystemDownloader::new("hive/<version>")))`.
- Fonts wie in `fonts.rs`: `FontStore::new()` + `fonts::system()` + `fonts::embedded()` + `fonts::scan(pfad)` für Projekt-Fonts.

Für reinen In-Memory-Text ohne Datei (z. B. ein neues, ungespeichertes Dokument)
gibt es in der CLI das Muster `STDIN_ID`/`EMPTY_ID`: eine eindeutige `FileId`
via `FileId::unique(RootedPath::new(VirtualRoot::Project, VirtualPath::new("<untitled>")?))`,
deren Inhalt ausschließlich aus dem Overlay kommt.

### 3.3 Compile-Thread und Watch-Schleife

Die CLI-Schleife blockiert in `watcher.wait()`. In Hive gibt es aber **zwei**
Auslöser für eine Neukompilierung: Dateiänderungen auf der Platte *und*
Tastatureingaben im Editor. Deshalb wartet der Compile-Thread auf **einen**
Kanal, in den beide Quellen schreiben:

```rust
pub enum Command {
    /// Editor-Puffer hat sich geändert.
    Edit { file: FileId, text: String },
    /// Einmal kompilieren und exportieren (= `typst compile`).
    Compile { output: Option<PathBuf> },
    /// Watch-Modus an/aus (= `typst watch`).
    SetWatching(bool),
    /// Eine beobachtete Datei hat sich auf der Platte geändert (vom Watcher).
    FsChanged,
    Shutdown,
}

pub enum Event {
    Compiling,
    Finished {
        duration: std::time::Duration,
        pages: Vec<RenderedPage>,        // für die Vorschau
        diagnostics: Vec<Diagnostic>,    // Fehler + Warnungen, schon mit Zeile/Spalte
        exported: Option<PathBuf>,
    },
    Failed { diagnostics: Vec<Diagnostic> },
}
```

Ablauf im Thread (entspricht `watch.rs`):

```rust
loop {
    let cmd = rx.recv()?;
    // Entprellen: alle weiteren, bereits wartenden Kommandos einsammeln,
    // nur das letzte Edit pro Datei anwenden (Tippen erzeugt viele Events).
    let batch = std::iter::once(cmd).chain(rx.try_iter()).collect::<Vec<_>>();
    apply(&mut world, &batch);            // set_overlay(...) usw.

    world.reset();
    events.send(Event::Compiling);
    let result = compile_once(&mut world, &config);   // siehe 3.4
    events.send(result);

    if watching {
        fs_watcher.update(world.dependencies())?;     // wie watcher.update(...) in der CLI
    }
    comemo::evict(10);
}
```

**Watcher:** `typst_kit::watcher::Watcher` hat einen blockierenden `wait()` und
einen internen Empfänger – er kann nicht gleichzeitig auf Editor-Kommandos
warten. Zwei Möglichkeiten:

- **Phase 1 (einfach):** Ein Watcher-Thread besitzt den `typst_kit::Watcher` und
  ruft in einer Schleife `wait()` auf, danach `tx.send(Command::FsChanged)`. Die
  Abhängigkeitsliste bekommt er nach jeder Kompilierung über einen eigenen
  Kanal und ruft vor dem nächsten `wait()` `update()` auf. Nachteil: eine neue
  Liste wird erst nach dem nächsten Ereignis übernommen.
- **Phase 2 (empfohlen):** Einen eigenen, kleinen Watcher direkt auf `notify`
  bauen (Vorlage: `typst-kit/src/watcher.rs`, ~200 Zeilen). Der `notify`-Callback
  schickt direkt `Command::FsChanged` in den Compile-Kanal; `update()` wird vom
  Compile-Thread aufgerufen. Batch-/Starve-Timeouts und `is_relevant_event_kind`
  übernehmen. Dateien mit aktivem Overlay ignorieren (sonst löst das Speichern
  aus dem Editor eine doppelte Kompilierung aus), ebenso die eigene Output-Datei.

### 3.4 `compile_once` für Hive

Entspricht `compile.rs`, aber ohne Terminal:

```rust
let start = Instant::now();
let Warned { output, warnings } = typst::compile::<PagedDocument>(&world);

match output {
    Ok(document) => {
        // Vorschau: nur sichtbare Seiten rendern (typst_render::render(page, &opts) -> Pixmap)
        // Export bei Bedarf: typst_pdf::pdf(&document, &pdf_options) -> Vec<u8> -> fs::write
    }
    Err(errors) => { /* Diagnosen umwandeln */ }
}
```

- **PDF-Optionen**: `pdf_options()` aus `compile.rs` übernehmen (Zeitstempel,
  Seitenbereiche, PDF/A-Standards, Tagging).
- **Export im Watch-Modus**: PDF nur schreiben, wenn der Benutzer es eingestellt
  hat (wie `typst watch input.typ out.pdf`) – für die Vorschau reicht das
  `PagedDocument` im Speicher.
- **Diagnosen**: statt `typst_kit::diagnostics::emit` (Terminal) Span → Datei/
  Zeile/Spalte umrechnen: `world.source(span.id())` → `source.range(span)` →
  `source.lines().byte_to_line_column(start)`. Ergebnis als einfache Struct an
  die GUI, damit der Editor Fehler markieren und die Statusleiste
  „kompiliert in 42 ms / mit Warnungen / mit Fehlern“ zeigen kann (die drei
  Zustände aus `watch::Status`).
- **Letztes gutes Dokument behalten**: bei Fehlern die Vorschau nicht leeren,
  sondern das zuletzt erfolgreiche Ergebnis weiter anzeigen.

### 3.5 Anbindung an GPUI

- Beim Start einen `CompileService` erzeugen (Thread starten, Kanäle anlegen) und
  in der `Hive`-View halten.
- Ereignisse aus dem Compile-Thread mit einem async-fähigen Kanal (z. B.
  `async-channel`, ohnehin im GPUI-Baum) entgegennehmen und in einer mit
  `cx.spawn(...)` gestarteten Task auf die View anwenden: Zustand setzen,
  `cx.notify()` aufrufen.
- Editor-Änderungen schicken `Command::Edit` – kein Debounce im UI-Thread nötig,
  das Bündeln passiert im Compile-Thread.
- Vorschau: `typst_render::render` liefert eine `tiny_skia::Pixmap` (RGBA). Als
  Bild an GPUI übergeben und nach Zoomstufe neu rendern (`RenderOptions`/PPI).
  Rendern gehört in den Compile-Thread oder einen Hintergrund-Task, nicht in
  `render()`.

---

## 4. Umsetzungsschritte

1. **Abhängigkeiten** aus Abschnitt 2 eintragen, `cargo build` prüfen (erster
   Build dauert, Typst ist groß).
2. **`HiveWorld` ohne Overlay**: Datei von der Platte kompilieren, PDF schreiben
   – das entspricht `typst compile` und ist der erste Test, dass World, Fonts und
   Pakete funktionieren (ein Dokument mit `#import "@preview/..."` testen).
3. **Compile-Thread** mit `Command`/`Event`-Kanälen; Statusleiste zeigt
   Kompilierzustand und Dauer.
4. **Watch-Modus Phase 1** mit `typst_kit::watcher::Watcher`; Bilder/Includes
   ändern und prüfen, dass neu kompiliert wird.
5. **Overlay** für Editor-Text; ungespeicherte Änderungen erscheinen sofort.
6. **Diagnosen** mit Zeile/Spalte in der GUI.
7. **Vorschau** per `typst-render`.
8. **Watcher Phase 2** (eigener `notify`-Watcher), wenn Phase 1 an Grenzen stößt.

## 5. Stolpersteine

- **Font-Scan ist langsam** – einmal beim Start im Hintergrund, nicht pro
  Kompilierung. Die CLI erzwingt den Scan vor der ersten Watch-Kompilierung,
  damit die angezeigte Dauer stimmt (`scan_fonts()`).
- **Paket-Downloads blockieren** `typst::compile`, solange sie laufen. Das ist auf
  dem Compile-Thread in Ordnung; in der GUI „lade Paket …“ anzeigen
  (`ProgressDownloader` aus typst-kit liefert die Fortschrittsereignisse).
- **`comemo::evict` nicht vergessen**, sonst wächst der Speicher mit jeder
  Kompilierung.
- **Eingabedatei fehlt noch / Root existiert nicht** – die CLI wartet dann per
  Watcher auf die Datei (`WorldCreationError::InputNotFound`); in Hive besser als
  Fehler in der GUI anzeigen.
- **Pfade**: Dateien außerhalb des Projekt-Roots sind für Typst nicht erreichbar
  („source file must be contained in project root“). Root bewusst wählen.
- **API-Stand**: Die gelesene CLI ist `main` vom 2026-12-03. Vor der Umsetzung
  die Signaturen auf docs.rs für die tatsächlich verwendete Version prüfen;
  `typst-kit` ändert sich zwischen Minor-Versionen gelegentlich.
