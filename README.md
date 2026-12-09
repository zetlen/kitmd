# kitmd

**Render Markdown and Mermaid diagrams directly in your terminal, with zero browser handoff and PNG output when you need a file.**

(Part of kit* series of graphic terminal apps:
[kitim](https://github.com/wensheng/kitim)
[kitmd](https://github.com/wensheng/kitmd)
[kitpdf](https://github.com/wensheng/kitpdf)
[kitdraw](https://github.com/wensheng/kitdraw)
[kitDOOM](https://github.com/wensheng/kitdoom))

(kitmd only runs on terminals that support Kitty Graphicas Protocol, such as: **Kitty**, **Ghostty**, **cmux**, **WezTerm**)

## Install

This is a fork of [wensheng/kitmd](https://github.com/wensheng/kitmd). Install it from this repository:

    cargo install --git https://github.com/zetlen/kitmd

---

## Why kitmd Exists

- Stop bouncing between terminal, browser tabs, and screenshot tools just to preview a README or diagram.
- Stop guessing whether docs, diagrams, and embedded images actually look right from inside your terminal workflow.
- Stop paying the Node/browser startup tax for Mermaid diagrams that should render instantly.

---

<!-- ## Show, Don’t Tell

![kitmd demo placeholder](docs/demo.gif)
-->

## Key Capabilities

- **Terminal-native previews** for Markdown and Mermaid in Kitty-compatible terminals, so docs stay close to your code.
- **Extremely fast display** View your rendered markdown or mermaid in milliseconds.
- **Browser-free Mermaid rendering** powered by a Rust rendering pipeline instead of a headless browser.
- **One-command PNG export** for Markdown documents or Mermaid diagrams when you need to share, archive, or attach the result.

---

## How To Use

```bash
kitmd README.md
kitmd diagram.mmd --theme light --zoom 1.25
kitmd docs/architecture.md -o architecture.png
```

---

## How It Works

```mermaid
flowchart TD
    input["Markdown or Mermaid input"] --> detect{"Input type"}
    detect -->|Markdown| markdown["Comrak GFM parser"]
    detect -->|Mermaid| mermaid["Rust Mermaid parser and layout"]

    markdown --> blocks["Markdown block renderer"]
    markdown --> code["Code blocks"]
    code -->|Terminal| text["Highlighted terminal text"]
    mermaid --> svg["Mermaid SVG renderer"]

    assets["Local images and bundled fonts"] --> blocks
    assets --> raster

    svg --> raster["resvg rasterizer"]
    blocks --> image["Raster image pipeline"]
    raster --> image

    image --> output{"Output target"}
    output -->|Terminal| kitty["Kitty graphics protocol"]
    output -->|File| png["PNG export"]
```

kitmd keeps the hot path local: Markdown is parsed with Comrak’s GFM extensions, Mermaid is parsed and laid out in Rust, local images and bundled fonts are resolved before rasterization, SVG is rasterized with resvg, and terminal output streams through the Kitty graphics protocol.

---

## CLI

```text
kitmd [--input-type auto|markdown|mermaid] [--width-cols N] [--theme auto|dark|light]
      [--prose-font F] [--heading-font F] [--mono-font F] [--syntax-theme T]
      [--zoom RATIO] [--output FILE.png] <FILE|->
kitmd init-config
```

In the terminal, the page is as wide as the terminal, or `--width-cols` columns when that is narrower. Every image is painted at exactly the pixel size of the cells it covers, on a transparent background, so the terminal's own background shows through. Text sizes come from the terminal's cell size: inline code is drawn at the size the monospace font needs to fill one cell per character.

Code blocks print as terminal text with syntax highlighting, so they can be selected and copied. This includes code blocks inside list items and quotes.

`--theme auto`, the default, asks the terminal for its background colour and picks dark or light text to match. If the terminal does not answer, kitmd uses dark.

`--output` writes a PNG file and skips terminal rendering. Markdown exports as one opaque PNG, 2040 px wide, with code blocks painted; Mermaid exports the rendered diagram PNG directly.

## Configuration

kitmd reads `$XDG_CONFIG_HOME/kitmd/config.toml`, or `~/.config/kitmd/config.toml` when `XDG_CONFIG_HOME` is not set. Run `kitmd init-config` to write a default config file to that path, moving any existing file to a `.bak` backup beside it. Every key is optional, and the command-line flags override the file.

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

[spacing]
page_margin = 0.5
paragraph_gap = 0.5
list_item_gap = 0.25
list_indent = 1.2
line_height = 1.25
```

Fonts can be any installed family. A family that is not installed prints a warning and falls back to the bundled Mona Sans or Monaspace Neon. Set `fonts.mono` to your terminal's font so inline code matches the code blocks printed beside it. Sizes are multipliers: `prose` scales body text, and `h1` to `h6` are relative to body text. Under `[spacing]`, `page_margin`, `paragraph_gap`, `list_item_gap`, and `list_indent` are multiples of the body text size (`0` is allowed for margins and gaps), and `line_height` is a multiple of each block's font size.
