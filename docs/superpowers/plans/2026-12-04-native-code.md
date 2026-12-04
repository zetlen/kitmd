# Native code blocks and exact-size transparent images: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** kitmd prints code blocks as highlighted terminal text between transparent images that are painted at exactly the size of the cells they occupy, with fonts and sizes taken from config and the measured cell.

**Architecture:** The markdown renderer returns an ordered list of blocks, painted or code, instead of a strip list. Painted blocks are sized from a `Layout` derived from the terminal's cell size, padded to whole rows, and sent without kitty scaling keys. Code blocks are written as SGR-coloured text by a separate writer. List items and quotes render their children block by block through a layout context.

**Tech Stack:** Rust 2024, comrak 0.52, cosmic-text 0.19, fontdb 0.23, ttf-parser 0.25, image 0.25, syntect 5.3 (new direct dependency), toml (new dependency).

**Spec:** `docs/superpowers/specs/2026-12-03-native-code-design.md`

## Global Constraints

- Do not modify anything under `src/mermaid_engine/`.
- `LICENSE` and the upstream copyright notice stay unchanged.
- Terminal output never sends an opaque image and never sends `c=` or `r=` in a kitty escape.
- Files written by `--output` composite onto the palette's opaque background and keep a 2040-pixel page width.
- PNG reference geometry: 170 columns, 12 by 30 pixel cells.
- Fallback cell size when nothing can be measured: 10 by 20 pixels.
- Default syntax themes: `base16-ocean.dark` for the dark palette, `InspiredGitHub` for the light palette.
- Config path: `$XDG_CONFIG_HOME/kitmd/config.toml` when `XDG_CONFIG_HOME` is set, otherwise `~/.config/kitmd/config.toml`.
- Default size multipliers: `prose = 1.0`, `h1 = 2.0`, `h2 = 1.6`, `h3 = 1.3`, `h4 = 1.15`, `h5 = 1.0`, `h6 = 1.0`.
- Bundled fallback families: `Mona Sans` for prose and headings, `Monaspace Neon` for monospace.
- Every commit is signed. Never pass `--no-gpg-sign` or disable signing.
- `cargo test` and `cargo clippy --all-targets -- -D warnings` pass at the end of every task.

## Review Focus

- **Control characters in code blocks.** A document can contain ESC and other C0 or C1 control characters inside a fence. They must never reach the terminal raw; a hostile document could otherwise move the cursor, retitle the window, or rewrite the clipboard. Expected: each is printed as U+FFFD. Test in Task 3.
- **Tabs and CRLF line endings in code.** Expected: tabs expand to the next multiple of 4 columns, measured from the code's own left edge, and `\r` before `\n` is dropped. Test in Task 3.
- **No terminal attached** (`kitmd file.md | cat`, or run from a script). Expected: no hang, the 10 by 20 fallback cell size, the dark palette. Test in Task 7.
- **A document that is empty, or is only one code block.** Expected: no panic. An empty document prints nothing; a code-only document prints the code. Test in Task 5.
- **A font with no x-height in its OS/2 table.** Expected: x-height falls back to 0.5 em. Test in Task 1.

---

### Task 1: Layout arithmetic from the cell size

**Files:**
- Create: `src/render/layout.rs`
- Modify: `src/render/mod.rs` (add `pub mod layout;`)

**Interfaces:**
- Produces:
  - `pub struct FaceMetrics { pub advance_em: f32, pub x_height_em: f32 }`
  - `pub fn face_metrics(face: &ttf_parser::Face) -> FaceMetrics`: `advance_em` is the horizontal advance of `'0'` divided by units per em. `x_height_em` is the OS/2 x-height divided by units per em, or `0.5` when the font has none.
  - `pub struct Sizes { pub prose: f32, pub h: [f32; 6] }` with `impl Default` using the Global Constraints multipliers.
  - `pub struct Layout { pub cols: u16, pub cell_width_px: u32, pub cell_height_px: u32, pub mono_px: f32, pub prose_px: f32, pub sizes: Sizes }`
  - `impl Layout { pub fn page_width_px(&self) -> u32; pub fn heading_px(&self, level: u8) -> f32; pub fn indent_cols(&self, indent_px: u32) -> u16 }`. `indent_cols` rounds up.
  - `pub fn mono_font_px(advance_em: f32, cell_width_px: u32) -> f32`, which returns `cell_width_px / advance_em`.
  - `pub fn prose_font_px(mono_px: f32, mono: FaceMetrics, prose: FaceMetrics, scale: f32) -> f32`, which returns `mono_px * mono.x_height_em / prose.x_height_em * scale`.
  - `pub fn pad_to_rows(height_px: u32, cell_height_px: u32) -> u32`, which rounds up to a multiple of the cell height, with a minimum of one row.
  - `pub const REFERENCE_COLS: u16 = 170; pub const REFERENCE_CELL: (u32, u32) = (12, 30);`

- [ ] **Step 1: Write the failing tests** in `src/render/layout.rs`:

```rust
#[test] fn mono_size_makes_advance_equal_cell_width() { assert_eq!(mono_font_px(0.5, 15), 30.0); }
#[test] fn pad_rounds_up_to_whole_rows() {
    assert_eq!(pad_to_rows(38, 38), 38);
    assert_eq!(pad_to_rows(39, 38), 76);
    assert_eq!(pad_to_rows(0, 38), 38);
}
#[test] fn prose_matches_mono_x_height() {
    let mono = FaceMetrics { advance_em: 0.5, x_height_em: 0.5 };
    let prose = FaceMetrics { advance_em: 0.55, x_height_em: 0.52 };
    assert!((prose_font_px(30.0, mono, prose, 1.0) - 28.846).abs() < 0.01);
}
#[test] fn reference_page_is_2040_px() { /* Layout with REFERENCE_COLS and REFERENCE_CELL */ assert_eq!(layout.page_width_px(), 2040); }
#[test] fn indent_rounds_up_to_cells() { /* cell_width_px 15 */ assert_eq!(layout.indent_cols(16), 2); }
#[test] fn bundled_fonts_have_positive_metrics() { /* parse assets/fonts/MonaSans.ttf and MonaspaceNeon.otf with ttf_parser */ assert!(m.advance_em > 0.0 && m.x_height_em > 0.0); }
```

- [ ] **Step 2: Run `cargo test layout::`.** Expected: compile failure, because the module does not exist yet.
- [ ] **Step 3: Implement** everything in the Interfaces block. A font with no OS/2 x-height takes the `0.5` fallback inside `face_metrics`.
- [ ] **Step 4: Run `cargo test layout::`.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(layout): derive font sizes and row padding from the cell size`.

### Task 2: Alpha compositing and transparent page backgrounds

**Files:**
- Modify: `src/render/image_renderer.rs` (`blend_pixel`, `RenderTheme`)
- Modify: `src/render/markdown.rs` (every `self.theme.background` used as a page or canvas background)

**Interfaces:**
- Produces:
  - `blend_pixel` performs source-over compositing that keeps destination alpha: `out_a = sa + da*(1-sa)`, and `out_rgb = (s*sa + d*da*(1-sa)) / out_a`. A fully transparent destination therefore takes the source colour and alpha.
  - `MarkdownRenderOptions` gains `pub transparent: bool`.
  - `MarkdownRenderer` gains `fn page_bg(&self) -> Rgba<u8>`, which returns `rgba(0,0,0,0)` when `transparent` is set and `theme.background` otherwise. Every canvas and spacer that today uses `theme.background` for the page uses `page_bg()`.
  - When `transparent` is set, `blockquote_bg` is not painted. A quote can be split around code rows that have no background, and a filled box would show the split. (Plan call.)

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn half_white_on_transparent_keeps_colour_and_alpha() { /* blend rgba(255,255,255,128) onto rgba(0,0,0,0) */ assert_eq!(px, rgba(255,255,255,128)); }
#[test] fn half_white_on_opaque_black_is_grey() { assert_eq!(px, rgba(128,128,128,255)); }
#[test] fn transparent_render_has_clear_background() { /* render "Hello" with transparent: true */ assert_eq!(img.get_pixel(0,0)[3], 0); assert!(img.pixels().any(|p| p[3] > 0)); }
```

- [ ] **Step 2: Run `cargo test blend` and `cargo test transparent_render`.** Expected: FAIL.
- [ ] **Step 3: Implement** everything in the Interfaces block.
- [ ] **Step 4: Run `cargo test`.** Expected: all tests pass, including the 54 existing ones.
- [ ] **Step 5: Commit** `feat(render): paint pages on a transparent background in terminal output`.

### Task 3: Code block writer

**Files:**
- Create: `src/render/code.rs`
- Modify: `src/render/mod.rs`, `Cargo.toml` (add `syntect = { version = "5.3", default-features = false, features = ["default-fancy"] }`)

**Interfaces:**
- Produces:
  - `pub struct CodeBlock { pub language: Option<String>, pub text: String, pub indent_cols: u16, pub quote_depth: u8 }`
  - `pub struct CodeStyle { pub left_pad_cols: u16, pub syntax_theme: String, pub bar_color: (u8, u8, u8) }`
  - `pub fn write_code_block<W: std::io::Write>(out: &mut W, block: &CodeBlock, style: &CodeStyle) -> std::io::Result<()>`
- Output shape. Each row is: `left_pad_cols` spaces, then for each enclosing quote the bar `\x1b[38;2;R;G;Bm▎\x1b[0m` followed by one space, then `indent_cols` spaces, then the highlighted code, then `\x1b[0m\n`. One empty row (pad and bars only) comes before the first code line and one after the last.
- Highlighting: syntect `SyntaxSet::load_defaults_newlines()` and `ThemeSet::load_defaults()`, loaded once with `once_cell::sync::Lazy`. Only foreground colours are written, as `\x1b[38;2;R;G;Bm`, and no background is set. When the language is missing or unknown, the code text is printed with no SGR.
- Sanitising, before highlighting: drop `\r` when it comes before `\n`; expand each `\t` to the next multiple of 4 columns; replace every remaining char in U+0000 to U+001F (except `\n`), U+007F, or U+0080 to U+009F with U+FFFD.
- An unknown `syntax_theme` name falls back to `base16-ocean.dark`.
- A line wider than the page is left for the terminal to soft-wrap. Mark this in a `// ponytail:` comment naming the ceiling: wrapped lines lose the indent.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn rust_code_is_highlighted_with_truecolor_fg() { /* language "rust", "fn main() {}\n" */ assert!(s.contains("\x1b[38;2;")); assert!(!s.contains("\x1b[48;")); }
#[test] fn every_row_ends_with_reset() { assert!(s.lines().all(|l| l.ends_with("\x1b[0m"))); }
#[test] fn unknown_language_prints_plain() { /* language "nope", pad 0, no quotes */ assert_eq!(s, "\x1b[0m\nhello\x1b[0m\n\x1b[0m\n"); }
#[test] fn quote_depth_prints_one_bar_per_quote() { /* quote_depth 2 */ assert_eq!(first_code_row.matches('▎').count(), 2); }
#[test] fn indent_and_pad_precede_code() { /* pad 2, indent 3, plain */ assert!(s.contains("\n     hello")); }
#[test] fn control_chars_are_replaced() { /* text "a\x1b[2Jb\x07c\n" */ assert!(!s.contains("\x1b[2J")); assert!(s.contains("a\u{FFFD}[2Jb\u{FFFD}c")); }
#[test] fn tabs_expand_and_crlf_is_dropped() { /* "\tx\r\nab\ty\r\n", plain, pad 0 */ assert!(s.contains("\n    x\x1b[0m\n")); assert!(s.contains("\nab  y\x1b[0m\n")); }
```

- [ ] **Step 2: Run `cargo test code::`.** Expected: FAIL.
- [ ] **Step 3: Implement** everything in the Interfaces block.
- [ ] **Step 4: Run `cargo test code::`.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(code): print code blocks as highlighted terminal text`.

### Task 4: Config file and installed fonts

**Files:**
- Create: `src/config.rs`
- Modify: `src/main.rs` (`mod config;`), `src/render/fonts.rs`, `src/render/image_renderer.rs` (`TextRenderer::new`, `attrs_for_style`, `TextBlockOptions`), `Cargo.toml` (add `toml = "0.8"`)

**Interfaces:**
- Produces:
  - `#[derive(Deserialize, Default)] pub struct Config { pub theme: Option<String>, pub syntax_theme: Option<String>, pub fonts: FontsConfig, pub sizes: SizesConfig }`. `FontsConfig` has `prose`, `heading`, and `mono` as `Option<String>`. `SizesConfig` has `prose` and `h1` to `h6` as `Option<f32>`. Both use `#[serde(default)]`.
  - `pub fn config_path() -> Option<PathBuf>`, following the Global Constraints rule.
  - `pub fn load_config(path: Option<&Path>) -> anyhow::Result<Config>`. A missing file gives `Config::default()`. Invalid TOML is an error that names the path.
  - `pub struct FontSet { pub prose: String, pub heading: String, pub mono: String }`
  - `pub fn resolve_fonts(db: &fontdb::Database, fonts: &FontsConfig) -> (FontSet, Vec<String>)`. The second value holds one warning per requested family that is not installed; that role then uses its bundled family.
  - `pub fn font_database() -> fontdb::Database`, which loads system fonts and then the bundled fonts.
  - `TextRenderer::new(fonts: FontSet) -> Self` builds its `FontSystem` from `font_database()`.
  - `TextBlockOptions` gains `pub heading: bool`. `attrs_for_style` uses `fonts.mono` for code spans, `fonts.heading` for other spans when `heading` is set, and `fonts.prose` otherwise. The `PROSE_FONT_FAMILY` and `CODE_FONT_FAMILY` constants become the bundled fallbacks only.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn parses_full_example_config() { /* the TOML block from the spec's Configuration section */ assert_eq!(c.fonts.mono.as_deref(), Some("IosevkaTermSlab Nerd Font Propo")); assert_eq!(c.sizes.h4, Some(1.15)); }
#[test] fn missing_file_is_default() { assert!(load_config(Some(Path::new("/nonexistent/k.toml"))).unwrap().fonts.prose.is_none()); }
#[test] fn invalid_toml_names_the_path() { assert!(err.to_string().contains("bad.toml")); }
#[test] fn xdg_config_home_wins() { /* set XDG_CONFIG_HOME=/x for this test */ assert_eq!(config_path().unwrap(), Path::new("/x/kitmd/config.toml")); }
#[test] fn missing_family_warns_and_falls_back() { /* prose = "No Such Font 123" */ assert_eq!(set.prose, "Mona Sans"); assert_eq!(warnings.len(), 1); }
```

- [ ] **Step 2: Run `cargo test config::` and `cargo test fonts::`.** Expected: FAIL.
- [ ] **Step 3: Implement** everything in the Interfaces block. Existing callers of `TextRenderer::new()` pass a `FontSet` of the bundled families until Task 5 wires the config through.
- [ ] **Step 4: Run `cargo test`.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(config): read fonts and sizes from config.toml and use installed fonts`.

### Task 5: Block output pipeline

**Files:**
- Modify: `src/render/markdown.rs`, `src/render/kitty.rs`, `src/main.rs`

**Interfaces:**
- Consumes: `Layout`, `pad_to_rows`, `REFERENCE_*` (Task 1); `transparent` and `page_bg` (Task 2); `CodeBlock` and `write_code_block` (Task 3); `Config`, `FontSet`, and `TextRenderer::new(FontSet)` (Task 4).
- Produces:
  - `pub enum Block { Painted(RgbaImage), Code(CodeBlock) }`
  - `MarkdownRenderOptions` becomes `{ layout: Layout, theme: ThemeMode, transparent: bool, zoom: f32, fonts: FontSet }`. `width_px` and `strip_height_px` are removed, and the page width comes from `layout.page_width_px()`.
  - `pub fn render_markdown_document(input: &str, base_dir: Option<&Path>, options: &MarkdownRenderOptions) -> Result<Vec<Block>>`. Every `Block::Painted` is exactly `page_width_px` wide, with a height that `pad_to_rows` has made a multiple of `cell_height_px`.
  - `render_markdown_document_image` paints every `Block::Code` with the existing `code_block`, composites onto the opaque background, and stacks the result.
  - Fenced and indented code blocks that are not `mermaid`, and HTML blocks that are not comments or images, become `Block::Code`, with `language` set to the first word of the info string.
  - `kitty::print_image(writer, image)` drops `PlacementOptions`, `rows_for_columns`, and the `c=`/`r=` keys.
  - Sizes: every fixed pixel constant in `markdown.rs` (font sizes, line heights, paddings, margins, and the `24` page margin) becomes its current value divided by `28.5` and multiplied by `layout.prose_px`. `28.5` is today's paragraph font size, `(17 + 2) * 1.5`, so this keeps today's proportions. Headings use `layout.heading_px(level)`. Inline code uses `layout.mono_px` in paragraphs and scales with its context elsewhere. `MARKDOWN_FONT_SCALE` and `MARKDOWN_FONT_SIZE_BUMP` are removed.
  - Explicit image widths are multiplied by `page_width_px / 2040`.
  - `main.rs` builds the `Layout` from `TerminalGeometry::current()` (columns are `--width-cols` or the pane width, minimum 20) for terminal output, and from `REFERENCE_*` for `--output`. It loads the config, resolves fonts, prints each warning once to stderr, then prints the blocks in order: `print_image` for painted blocks and `write_code_block` for code. `CodeStyle.left_pad_cols` is the page margin in cells.

- [ ] **Step 1: Write the failing tests** in `markdown.rs`:

```rust
#[test] fn code_fence_splits_output_into_three_blocks() { /* "para\n\n```rust\nfn x(){}\n```\n\npara" */ assert!(matches!(&b[..], [Block::Painted(_), Block::Code(c), Block::Painted(_)] if c.language.as_deref() == Some("rust"))); }
#[test] fn painted_blocks_fill_whole_rows() { /* layout 80 cols, 15x38 */ for p in painted { assert_eq!(p.width(), 1200); assert_eq!(p.height() % 38, 0); } }
#[test] fn mermaid_fence_stays_painted() { assert!(matches!(&b[..], [Block::Painted(_)])); }
#[test] fn html_block_becomes_code_without_language() { assert!(matches!(&b[..], [Block::Code(c)] if c.language.is_none())); }
#[test] fn empty_document_has_no_blocks() { assert!(b.is_empty()); }
#[test] fn code_only_document_is_one_code_block() { assert_eq!(b.len(), 1); }
#[test] fn heading_text_is_larger_than_prose() { /* compare painted text height for "# A" and "A" */ }
```

Change `kitty.rs`'s `emits_kitty_png_escape_sequence` to assert `!text.contains(",c=") && !text.contains(",r=")`. Keep `writes_markdown_output_at_default_width` asserting 2040. Delete the strip test `writes_markdown_output_as_one_combined_png_file` along with `blocks_to_strips`, and replace it with an assertion that a document containing a code fence produces one PNG with an opaque `[3] == 255` pixel at (0, 0).

- [ ] **Step 2: Run `cargo test`.** Expected: the new tests FAIL.
- [ ] **Step 3: Implement** everything in the Interfaces block.
- [ ] **Step 4: Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.** Expected: PASS.
- [ ] **Step 5: Run it in this pane:** `cargo run --release -- README.md`. Expected: no seams between images; code blocks print as coloured text.
- [ ] **Step 6: Commit** `feat(render): print code blocks between exact-size painted blocks`.

### Task 6: Lists and quotes render block by block

**Files:**
- Modify: `src/render/markdown.rs` (`render_block`, `render_list`, `blockquote_block`)

**Interfaces:**
- Consumes: `Block` and `Layout::indent_cols` (Tasks 1 and 5).
- Produces:
  - `#[derive(Clone, Copy, Default)] struct Context { indent_px: u32, quote_depth: u8 }`. `render_block` takes `ctx: Context` as a new parameter.
  - A list item renders each child through `render_block` with `indent_px` increased by the list indent, which is today's `46` px scaled as in Task 5. The item's marker (`•` for bullets, `N.` for ordered lists) is painted to the left of its first painted child, at the parent indent. A child list increases the indent again.
  - A blockquote renders each child with `quote_depth + 1`. Each painted child draws one bar per quote level, in `theme.blockquote_bar`, at a fixed step from the page margin, and its content starts after the bars.
  - A code child becomes `Block::Code` with `indent_cols = layout.indent_cols(ctx.indent_px)` and `quote_depth = ctx.quote_depth`.
  - `blockquote_block` and the `collect_rich_text` calls in `render_list` are removed. `collect_rich_text` stays only if other callers remain.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn nested_list_items_are_separate_blocks() { /* "- two\n  - nested" */ assert_eq!(painted_count, 2); assert!(first_ink_x(&b[1]) > first_ink_x(&b[0])); }
#[test] fn code_in_list_item_is_indented_code() { /* "1. Install:\n\n   ```sh\n   cargo install x\n   ```" */ assert!(matches!(code, CodeBlock { indent_cols: 1.., quote_depth: 0, .. })); }
#[test] fn code_in_quote_has_quote_depth() { /* "> text\n>\n> ```\n> x\n> ```" */ assert_eq!(code.quote_depth, 1); }
#[test] fn code_in_list_is_no_longer_dropped() { assert!(code.text.contains("cargo install x")); }
```

`first_ink_x` is a test helper that returns the smallest x of a pixel with alpha above 0.

- [ ] **Step 2: Run `cargo test list` and `cargo test quote`.** Expected: FAIL.
- [ ] **Step 3: Implement** everything in the Interfaces block.
- [ ] **Step 4: Run `cargo test`.** Expected: PASS.
- [ ] **Step 5: Commit** `fix(render): render list items and quotes block by block`.

### Task 7: Automatic palette, new flags, and README

**Files:**
- Modify: `src/terminal_geometry.rs`, `src/main.rs`, `README.md`

**Interfaces:**
- Produces:
  - `pub fn query_background_rgb() -> Option<(u8, u8, u8)>` sends `\x1b]11;?\x1b\\` to `/dev/tty`, with the same raw mode and 50 ms timeout as `query_cell_size_with_csi`. It returns `None` when `/dev/tty` cannot be opened. Refactor the shared raw-read loop into `fn query_tty(request: &[u8], parse: fn(&[u8]) -> Option<T>) -> Option<T>`.
  - `fn parse_osc11_response(data: &[u8]) -> Option<(u8, u8, u8)>` accepts `rgb:RRRR/GGGG/BBBB` and `rgb:RR/GG/BB`, terminated by BEL or ST, and keeps the high byte of each 16-bit channel.
  - `pub fn palette_for(rgb: (u8, u8, u8)) -> ThemeMode` uses the sRGB relative luminance: below `0.5` is `Dark`, otherwise `Light`.
  - `ThemeArg` gains `Auto`, which is the default. Precedence: flag, then config `theme`, then `Auto`. `Auto` with `--output` resolves to `Dark` without querying.
  - New flags: `--prose-font`, `--heading-font`, `--mono-font`, `--syntax-theme`. Each overrides the config key of the same name.
  - README: document the config file with the example from the spec, the new flags, and `--theme auto`. Remove the statement that `--width-cols` defaults to "1.6x letter width".

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn parses_osc11_with_bel_and_st() { assert_eq!(parse_osc11_response(b"\x1b]11;rgb:1414/1818/1c1c\x07"), Some((0x14,0x18,0x1c))); assert_eq!(parse_osc11_response(b"\x1b]11;rgb:ff/ff/ff\x1b\\"), Some((255,255,255))); }
#[test] fn dark_and_light_backgrounds_pick_palettes() { assert_eq!(palette_for((0x14,0x18,0x1c)), ThemeMode::Dark); assert_eq!(palette_for((250,250,248)), ThemeMode::Light); }
#[test] fn flag_beats_config_beats_auto() { /* resolve_theme(Some(Light), Some("dark")) == Light; resolve_theme(None, Some("light")) == Light */ }
#[test] fn auto_without_terminal_is_dark() { /* resolve_theme with a query closure that returns None */ assert_eq!(t, ThemeMode::Dark); }
#[test] fn font_flags_override_config() { /* --mono-font X with config mono = Y */ assert_eq!(fonts.mono.as_deref(), Some("X")); }
```

- [ ] **Step 2: Run `cargo test`.** Expected: FAIL.
- [ ] **Step 3: Implement** everything in the Interfaces block. `resolve_theme` takes the query as a parameter so the test can pass a closure that returns `None`.
- [ ] **Step 4: Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.** Expected: PASS.
- [ ] **Step 5: Run `printf 'a\n```rust\nfn x(){}\n```\n' | cargo run --release -- - | cat`.** Expected: it returns within a second and prints escape sequences, with no hang.
- [ ] **Step 6: Commit** `feat(theme): pick the palette from the terminal background and add font flags`.

### Task 8: Verify in the real terminal

**Files:** none changed, unless a bug is found.

- [ ] **Step 1:** `cargo install --path . --force`.
- [ ] **Step 2:** Write a test document with prose, inline code, a fenced Rust block, a block with no language, a numbered list with a code block in item 2, a quote containing code, a nested bullet list, a table, and a Mermaid diagram.
- [ ] **Step 3:** In a Ghostty pane inside Herdr, render it at two pane widths: `herdr pane resize` to about 120 and about 80 columns.
- [ ] **Step 4:** Ask the user to confirm the spec's Verification items: no seams or doubled lines, inline code the same size as code-block text, code selectable and copyable, the terminal background visible through every image.
- [ ] **Step 5:** `kitmd test.md --output /tmp/t.png`. Confirm one opaque 2040-pixel-wide image with code painted.
