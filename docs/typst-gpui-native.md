# typst-gpui: natives Rendering

Ziel: Die Vorschau zeichnet Typsts Layout (`PagedDocument` → `Page` → `Frame`)
direkt mit GPUI-Primitiven, statt jede Seite als Bitmap zu rastern. Was GPUI
nicht kann, wird **pro Element** mit `typst-render` gerastert (Fallback).

Versionen: `gpui 0.2.2`, `typst 0.15.1` (+ `typst-layout`, `typst-render`,
`typst-kit` 0.15.1). Quelltexte liegen unter
`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

## Datenfluss

```text
compile thread:  typst::compile → Arc<PagedDocument>  (statt Bitmaps)
UI:              Preview hält das Dokument; DocumentElement (eigenes GPUI-Element)
                 paint(): für jede sichtbare Seite render::paint_frame(page.frame, Affine, Painter)
```

`render/mod.rs` legt die gemeinsamen Typen fest (nicht ändern ohne Absprache):

- `Affine` – pt → Fenster-px (`x' = a·x + c·y + e`, `y' = b·x + d·y + f`),
  `pre_translate`, `pre_transform` (Typst-`Transform`), `apply`,
  `is_axis_aligned`, `uniform_scale`.
- `Painter { window, cx, caches }`, `RenderCaches { fonts, rasters }`.
- `Unsupported` – **Vertrag:** Ein Item-Painter malt entweder vollständig und
  gibt `Ok(())` zurück, oder malt **nichts** und gibt `Err(Unsupported)`
  zurück. Dann ruft der Kern `raster::paint_fallback`.

## Typst-Seite (was zu zeichnen ist)

`Frame::items()` → `(Point, FrameItem)`:

| `FrameItem` | Inhalt |
| --- | --- |
| `Group(GroupItem)` | `frame`, `transform: Transform` (sx, ky, kx, sy: Ratio; tx, ty: Abs), `clip: Option<Curve>` |
| `Text(TextItem)` | `font: FontInstance`, `size: Abs`, `fill: Paint`, `stroke: Option<FixedStroke>`, `glyphs: Vec<Glyph>` (`id: u16`, `x_advance`, `x_offset`, `y_advance`, `y_offset`: `Em`) |
| `Shape(Shape, Span)` | `geometry: Line(Point) / Rect(Size) / Curve(Curve)`, `fill: Option<Paint>`, `fill_rule`, `stroke: Option<FixedStroke>` (paint, thickness, cap, join, dash, miter_limit) |
| `Image(Image, Size, Span)` | `ImageKind::Raster / Svg / Pdf`; Raster: `dynamic() -> &Arc<DynamicImage>` |
| `Link`, `Tag` | nicht zeichnen |

- Item-Position ist der Ursprung des Items; bei Text die **Grundlinie**.
- `Paint::Solid(Color)` (→ `color.to_rgb().into_components()` für RGBA; **nicht** `to_vec4()`, das liefert die Komponenten im eigenen Farbraum, z. B. Oklab/CMYK), `Paint::Gradient(Linear/Radial/Conic)`, `Paint::Tiling`.
- `Page { frame, bleed, fill: Smart<Option<Paint>>, numbering, supplement, number }` –
  alle Felder `pub`, also für den Fallback frei konstruierbar.
  Hintergrund: `page.fill_or_white()`.
- `typst_render::render(&Page, &RenderOptions { pixel_per_pt, render_bleed })` → `tiny_skia::Pixmap` (premultiplied RGBA).
- Font: `FontInstance` (schauen, wie man an `Font` kommt), `Font::data() -> &Bytes`, `index()`, `info()` (family, variant: weight/style/stretch), `ttf() -> &ttf_parser::Face`, `units_per_em()`.

## GPUI-Seite (womit gezeichnet wird)

| API | Zweck | Grenzen |
| --- | --- | --- |
| `window.paint_quad(fill(bounds, bg))` / `quad(…)` | Rechtecke inkl. Rahmen, Ecken | nur achsenparallel |
| `PathBuilder::fill()` / `::stroke(w)` + `move_to/line_to/cubic_bezier_to/close`, `.transform(lyon Transform)`, `.dash_array(&[Pixels])`, `.with_style(PathStyle::Stroke(StrokeOptions)/Fill(FillOptions))` → `window.paint_path(path, Background)` | Kurven, Linien, beliebig transformiert (lyon tesselliert) | Caps/Joins/Fill-Rule über lyon-Options |
| `Background`: `solid_background`, `linear_gradient(angle, from, to)` | Farben | Verlauf nur 2 Stopps, linear |
| `window.paint_glyph(origin, FontId, GlyphId, font_size, Hsla)` | Glyphen; `origin.y` = Grundlinie | keine Rotation/Scherung |
| `window.paint_emoji(…)` | Farbglyphen | wie oben |
| `window.paint_image(bounds, corner_radii, Arc<RenderImage>, frame_index, grayscale)` | Bitmaps (BGRA!) | nur achsenparallel |
| `window.with_content_mask(Some(ContentMask { bounds }), …)` | Clipping | nur Rechtecke |
| `cx.drop_image(Arc<RenderImage>, None)` | Textur freigeben | sonst Leck im Atlas |
| `window.scale_factor()` | px → Gerätepixel | für scharfes Rastern |

## Stolpersteine (geprüft)

1. **`GlyphId` ist nicht konstruierbar** (`pub struct GlyphId(pub(crate) u32)`,
   `#[repr(C)]`). Ausweg: `unsafe { std::mem::transmute::<u32, GlyphId>(id) }`
   – Layout ist durch `repr(C)` mit einem `u32`-Feld identisch. Mit
   `const _: () = assert!(size_of::<GlyphId>() == 4);` absichern und
   kommentieren. GPUI ist auf 0.2.x festgelegt.
2. **Fonts registrieren:** `cx.text_system().add_fonts(vec![Cow::Borrowed(&'static [u8])])`.
   **Nur `Cow::Borrowed` verwenden:** Der Windows-Pfad (`direct_write.rs`
   `add_fonts`) legt eine In-Memory-Referenz **ohne Kopie** an; `Cow::Owned`
   würde nach dem Aufruf freigegeben → Use-after-free. Also Font-Bytes einmal
   pro Font leaken (`Box::leak` / `Vec::leak`) und merken, dass sie
   registriert sind. Jeder `add_fonts`-Aufruf baut die Collection neu → nicht
   pro Frame aufrufen, nur für neue Fonts.
3. **Font auflösen:** `cx.text_system().font_id(&Font { family, weight, style, .. })`.
   Windows sucht zuerst in der eigenen (registrierten) Collection, dann in den
   Systemschriften. Risiko: Familienname/Gewicht stimmen nicht eindeutig (gleicher
   Name als Systemschrift in anderer Version, optische Größen, TTC-Index,
   variable Fonts). **Prüfen**, ob die aufgelöste Schrift wirklich dieselbe
   ist: z. B. für einige Zeichen `cx.text_system().advance(font_id, size, ch)`
   mit Typsts `ttf().glyph_hor_advance(glyph_index(ch))` vergleichen. Passt es
   nicht → `Unsupported` (Fallback) für diesen Font, Ergebnis cachen.
4. **Glyphen drehen geht nicht** (`paint_glyph` setzt die Transformation fest
   auf Einheitsmatrix). Gedrehter/gescherter/ungleichmäßig skalierter Text →
   `Unsupported`.
5. **`RenderImage` erwartet BGRA**; tiny-skia liefert premultiplied RGBA →
   Kanäle 0 und 2 tauschen. (Siehe bisheriges `compile.rs::render_page`.)
6. **Speicher:** Jede neue `RenderImage` belegt Atlas-Platz, bis
   `cx.drop_image` aufgerufen wird.

## Aufteilung

| Datei | Verantwortlich | Inhalt |
| --- | --- | --- |
| `render/mod.rs` (`paint_frame`), `preview.rs`, `compile.rs`, `service.rs`, `lib.rs` | Kern | Frame-Walk, Gruppen (Transform, Rechteck-Clip → Content-Mask, sonst Fallback), Dispatch, `DocumentElement` mit Scrollen/Einpassen, Dokument statt Bitmaps vom Compile-Thread |
| `render/text.rs` | Text | `FontRegistry`, `paint_text` |
| `render/shape.rs` | Formen | `paint_shape` |
| `render/raster.rs` | Raster | `RasterCache`, `paint_image`, `paint_fallback` |
