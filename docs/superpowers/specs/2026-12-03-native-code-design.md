# Native code blocks, exact-size images, and configurable fonts

## Intent

This fork exists so that bugs in kitmd's architecture can be fixed here instead of waiting on upstream. kitmd is by Wensheng and is MIT-licensed; `LICENSE` and the copyright notice stay as they are.

kitmd paints a whole markdown document as images. Two problems come from that design:

- Monospace text is painted in a different font and size from the terminal's own text, and it cannot be selected or copied.
- Images are scaled by the terminal. kitmd paints a 2040-pixel-wide page, cuts it into 1800-pixel strips regardless of content, and asks the terminal to stretch each strip over a whole number of cells. Text lines that fall on a strip boundary are drawn twice, and text size has no relation to the terminal's font.

This change makes code blocks terminal text with syntax highlighting, paints every image at exactly the pixel size it occupies, on a transparent background, derives text sizes from the terminal's measured cell size, and lets the user choose installed fonts.

## Goals

- Fenced code blocks and HTML blocks are printed as terminal text, with syntax highlighting, between images. This includes code blocks inside list items and blockquotes, at the item's or quote's indent.
- In terminal output, images have a transparent background. The terminal's own background shows through, so images, code text, and padding rows all sit on one background.
- Nested lists keep their structure and indent.
- No image is scaled by the terminal. Each image is painted at the width and height, in device pixels, of the cells it occupies.
- No line of text is split between two images.
- Painted text is sized from the terminal's measured cell size, so painted inline code matches the terminal's monospace text in size.
- Prose, heading, and monospace font families can be set to any installed font, in a config file and on the command line.
- Output goes to the terminal's scrollback, as it does now. The program prints and exits.
- `--output file.png` keeps working and still paints code blocks, because a PNG has no terminal. Painted code blocks in the PNG stay unhighlighted, as they are today.

## Non-goals

- Inline code inside paragraphs, lists, tables, and quotes stays painted. Printing it as terminal text would require locking every line of prose to the terminal grid.
- A full-screen viewer with its own scrolling, live reload, or redraw on resize.
- Table column widths and other layout bugs outside lists and quotes. They are separate changes.
- Changes to the Mermaid engine in `src/mermaid_engine/`. Keeping it unchanged keeps upstream fixes to it easy to merge.
- Sixel, iTerm2, or other graphics protocols.

## Anti-goals

- Painted inline code that is visibly a different size from the terminal text printed in code blocks beside it.
- Any visible seam, gap, or doubled line between consecutive images.
- A change that makes the PNG output worse.

## Constraints

- The target terminals are Ghostty and Kitty, inside or outside Herdr. Herdr passes kitty graphics through and keeps images in scrollback.
- Cell size comes from `TIOCGWINSZ`, with the `CSI 16 t` query as the fallback. Both are already in `src/terminal_geometry.rs`. On the development machine, Ghostty reports 15 by 38 device pixels per cell, with `font-family = IosevkaTermSlab Nerd Font Propo` and `font-size = 15`.
- Rendering uses cosmic-text, fontdb, and image, as now.

## Approaches considered

1. **Print to scrollback (chosen).** The program walks the document once, prints an image for each painted block and terminal text for each code block, and exits. The user scrolls with the terminal's scrollback. Redrawing after a resize or an edit means running the program again.
2. **Full-screen viewer, in the manner of `less`.** The program keeps the document in memory, scrolls it itself, and redraws on resize and on file changes. Rejected for now: it needs a scroll and redraw loop, clipping for code blocks, and partial-image placement, and Herdr does not keep a history of an alternate screen. A `--watch` mode could be added later on top of the same renderer.

For inline code, painting it in the terminal's monospace font at the measured cell size was chosen over printing it as terminal text inside painted paragraphs. That option is listed under non-goals.

## Design

### Output is a sequence of blocks

`render_markdown_blocks` returns an ordered list of blocks instead of a list of images:

```rust
enum Block {
    Painted(RgbaImage),
    Code {
        language: Option<String>,
        text: String,
        indent_cols: u16,   // left indent from enclosing list items and quotes
        quote_depth: u8,    // number of enclosing blockquotes
    },
}
```

- Fenced and indented code blocks become `Block::Code`, except code blocks whose info string is `mermaid`, which stay painted diagrams.
- HTML blocks that `code_block` paints today become `Block::Code` with no language.
- Every other block is `Block::Painted`, as now.

The terminal output path prints the blocks in order. The PNG output path paints `Block::Code` with the existing `code_block` function and stacks everything into one image, as `render_markdown_document_image` does now.

`blocks_to_strips` and `strip_height_px` are removed. Each painted block is sent as its own image.

### Lists and quotes are rendered block by block

Today `render_list` and `blockquote_block` flatten each list item or quote into one run of text with `collect_rich_text`. That merges nested list items into their parent's text and drops code blocks inside items. Instead:

- A list item renders its child blocks in order through `render_block`, with a layout context that carries the current left indent and quote depth.
- The item's marker (`•` or `1.`) is painted at the start of its first painted child.
- A nested list inside an item renders with the indent increased by one level.
- A code block inside an item becomes `Block::Code` with `indent_cols` set to the item's indent, rounded up to whole cells.
- A blockquote renders its child blocks with `quote_depth` increased by one. Painted children draw the quote bar in their image. Code children print `▎` in the quote-bar colour at the bar's column, once per enclosing quote, before the indent.

### Images are painted at their placed size

- The page width in pixels is `cols * cell_width_px`. `cols` is the pane width, or `--width-cols` when given.
- Every painted block is padded at the bottom with transparent pixels until its height is a multiple of `cell_height_px`.
- Images are sent with no `c=` or `r=` key. The terminal shows them at their own pixel size, which by construction fills whole cells.
- `rows_for_columns` and the placement options it serves are removed.

### Text sizes come from the cell size

- The monospace font size is the size at which the configured monospace font's advance width equals `cell_width_px`. For a terminal using the same font, painted inline code then lines up with the terminal's own text.
- The prose font size is set so the prose font's x-height equals the monospace font's x-height at that size, multiplied by `sizes.prose` from the config.
- Heading sizes are the prose size multiplied by `sizes.h1` to `sizes.h6`.
- Line heights, padding, and margins are expressed in multiples of the prose font size, replacing the fixed pixel constants and `MARKDOWN_FONT_SCALE`.
- When no cell size can be measured, the program uses the current default of 10 by 20 pixels.
- Inline code is sized relative to the text around it. In a paragraph it is exactly the monospace size above. In a heading or table it scales with that heading or table. (Design call, not discussed.)

### Backgrounds are transparent

- In terminal output, the page background is fully transparent. Glyphs are written in their foreground colour with the glyph's coverage as alpha, instead of being blended onto an opaque background colour. Inline-code backgrounds, table borders, rules, and quote bars are painted in their own colours as now.
- Text colours must contrast with a background the program does not control. At startup the program asks the terminal for its background colour with `OSC 11`, using the same raw-mode read and timeout as the existing `CSI 16 t` query. A background with relative luminance below 0.5 selects the dark palette; otherwise the light palette. If the terminal does not answer, the dark palette is used.
- `--theme dark` or `--theme light` skips the query. The config default is `theme = "auto"`.
- Files written by `--output` are the one exception: they composite the page onto the palette's opaque background colour, as today, because a file has no terminal behind it. Images sent to the terminal are never opaque.

### PNG output uses a fixed reference geometry

`--output` does not measure the terminal, so the same command gives the same PNG everywhere. It feeds the same sizing code a fixed reference geometry: 120 columns of 17 by 40 pixel cells, a 2040-pixel page, the same width as today. The existing tests that assert a 2040-pixel width stay valid. (Design call, not discussed.)

### Explicit image widths keep their proportion of the page

A width such as `![](a.png | width=400)` or `<img width="400">` is read as pixels on the 2040-pixel reference page and scaled by `page_width_px / 2040`. An image keeps the same share of the page width that it has today. (Design call, not discussed.)

### Code blocks are terminal text

- Highlighting uses syntect with its bundled syntaxes and themes. The language comes from the first word of the info string. An unknown or missing language prints without highlighting.
- Colours are written as 24-bit SGR sequences.
- Code text uses the syntect theme's foreground colours on the terminal's own background, matching the transparent images. No background colour is set. The default `syntax_theme` follows the resolved palette: `base16-ocean.dark` for dark and `InspiredGitHub` for light. (Design call, not discussed.)
- Each line is indented to line up with the left edge of painted text, plus `indent_cols` and any quote bars.
- One empty row is printed above and below the code.
- The SGR state is reset after every line, so a code block can never leave colour attributes set for the next block.

### Configuration

The config file is `~/.config/kitmd/config.toml`, or `$XDG_CONFIG_HOME/kitmd/config.toml` when that is set. Every key is optional. Command-line flags override the file.

```toml
theme = "auto"                    # "auto", "dark", or "light"
syntax_theme = "base16-ocean.dark"

[fonts]
prose = "Mona Sans"
heading = "Mona Sans"
mono = "IosevkaTermSlab Nerd Font Propo"

[sizes]
prose = 1.0
h1 = 2.0
h2 = 1.6
h3 = 1.3
h4 = 1.15
h5 = 1.0
h6 = 1.0
```

- Installed fonts are loaded with `fontdb::Database::load_system_fonts`, alongside the bundled Mona Sans and Monaspace Neon.
- A configured family that is not installed produces one warning on stderr, and the bundled font is used instead.
- The new flags are `--prose-font`, `--heading-font`, `--mono-font`, and `--syntax-theme`.

## Left to the builder

- Whether a code line wider than the page is soft-wrapped by the terminal or cut at the page edge. Mark the choice in the code.
- The default heading multipliers, tuned by eye on a real document.
- Whether consecutive painted blocks are merged into one image to send fewer escape sequences. This only matters if output is visibly slow on long documents.
- How the tests are split. At minimum, the row-padding arithmetic, the font-size derivation, and the SGR output of a highlighted code block each need a test that fails when the logic breaks.

## Verification

- Render a document with prose, inline code, a fenced Rust block, a block with no language, a table, and a Mermaid diagram in a Ghostty pane inside Herdr, at two pane widths.
- Confirm there is no seam or doubled line between images, that inline code and code-block text are the same size, and that code text can be selected and copied.
- Confirm `--output file.png` still produces one image with code blocks painted.
