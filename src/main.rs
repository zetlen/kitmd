mod mermaid_engine;
mod render;
mod config;
mod terminal_geometry;

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

use crate::render::{
    code::{CodeStyle, write_code_block},
    fonts::{FontSet, font_database, resolve_fonts},
    image_renderer::{RenderTheme, RenderedImage, ThemeMode},
    kitty::print_image,
    layout::{
        Layout, REFERENCE_CELL, REFERENCE_COLS, Sizes, Spacing, family_metrics, mono_font_px,
        prose_font_px,
    },
    markdown::{
        Block, MarkdownRenderOptions, max_terminal_block_height_px, page_margin_px,
        render_markdown_document, render_markdown_document_image,
    },
    mermaid::{MermaidRenderOptions, render_mermaid_png},
};
use crate::terminal_geometry::{TerminalGeometry, palette_for, query_background_rgb};

const DEFAULT_RENDER_ZOOM: f32 = 2.0;
const DEFAULT_ZOOM_MULTIPLIER: f32 = 1.0;
const MIN_COLS: u16 = 20;

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "Render Markdown and Mermaid directly in Kitty-compatible terminals",
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// The file to view (.md, .markdown, .mkd, .mmd, .mermaid). Use '-' for stdin.
    file: Option<PathBuf>,

    /// Override input type detection.
    #[arg(long = "input-type", value_enum, default_value_t = InputType::Auto)]
    input_type: InputType,

    /// Markdown layout width in terminal columns. Defaults to the terminal's width.
    #[arg(long = "width-cols")]
    width_cols: Option<u16>,

    /// Text colours. "auto" asks the terminal for its background colour. [default: auto]
    #[arg(long = "theme", value_enum)]
    theme: Option<ThemeArg>,

    /// Font family for body text. Overrides `fonts.prose` in the config file.
    #[arg(long = "prose-font")]
    prose_font: Option<String>,

    /// Font family for headings. Overrides `fonts.heading` in the config file.
    #[arg(long = "heading-font")]
    heading_font: Option<String>,

    /// Font family for inline code. Overrides `fonts.mono` in the config file.
    #[arg(long = "mono-font")]
    mono_font: Option<String>,

    /// syntect theme for code blocks. Overrides `syntax_theme` in the config file.
    #[arg(long = "syntax-theme")]
    syntax_theme: Option<String>,

    /// Mermaid zoom multiplier relative to the default size. 1.5 is 150% of default, 0.5 is half default.
    #[arg(short = 'z', long = "zoom", default_value_t = DEFAULT_ZOOM_MULTIPLIER, value_parser = parse_zoom)]
    zoom: f32,

    /// Save rendered output to a PNG file instead of printing Kitty graphics.
    #[arg(short = 'o', long = "output", value_parser = parse_png_output_path)]
    output: Option<PathBuf>,
}

#[derive(Subcommand, Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    /// Write a default config file, backing up any existing one.
    InitConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum InputType {
    Auto,
    Markdown,
    Mermaid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ThemeArg {
    Auto,
    Dark,
    Light,
}

/// The flag wins over the config file's `theme`. "auto", or neither, asks the
/// terminal; a PNG has no terminal behind it and uses the dark palette.
fn resolve_theme(
    flag: Option<ThemeArg>,
    config: Option<&str>,
    png: bool,
    query: impl FnOnce() -> Option<(u8, u8, u8)>,
) -> ThemeMode {
    let choice = flag.unwrap_or_else(|| match config {
        Some("dark") => ThemeArg::Dark,
        Some("light") => ThemeArg::Light,
        Some("auto") | None => ThemeArg::Auto,
        Some(other) => {
            eprintln!("kitmd: unknown theme \"{other}\" in config; using auto");
            ThemeArg::Auto
        }
    });
    match choice {
        ThemeArg::Dark => ThemeMode::Dark,
        ThemeArg::Light => ThemeMode::Light,
        ThemeArg::Auto if png => ThemeMode::Dark,
        ThemeArg::Auto => query().map_or(ThemeMode::Dark, palette_for),
    }
}

fn merge_font_flags(args: &Args, config: config::FontsConfig) -> config::FontsConfig {
    config::FontsConfig {
        prose: args.prose_font.clone().or(config.prose),
        heading: args.heading_font.clone().or(config.heading),
        mono: args.mono_font.clone().or(config.mono),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileType {
    Markdown,
    Mermaid,
}

#[derive(Debug, Clone, Copy)]
enum OutputTarget<'a> {
    Terminal,
    Png(&'a Path),
}

fn detect_file_type(path: &Path) -> FileType {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "mmd" | "mermaid" => FileType::Mermaid,
        _ => FileType::Markdown,
    }
}

fn resolve_input_type(input_type: InputType, path: Option<&Path>) -> FileType {
    match input_type {
        InputType::Markdown => FileType::Markdown,
        InputType::Mermaid => FileType::Mermaid,
        InputType::Auto => path.map(detect_file_type).unwrap_or(FileType::Markdown),
    }
}

/// Choices that come from flags and the config file rather than the document.
#[derive(Debug, Clone)]
struct RenderSettings {
    width_cols: Option<u16>,
    theme: ThemeMode,
    zoom: f32,
    fonts: FontSet,
    sizes: Sizes,
    spacing: Spacing,
    syntax_theme: Option<String>,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            width_cols: None,
            theme: ThemeMode::Dark,
            zoom: DEFAULT_RENDER_ZOOM,
            fonts: FontSet::bundled(),
            sizes: Sizes::default(),
            spacing: Spacing::default(),
            syntax_theme: None,
        }
    }
}

fn load_settings(args: &Args) -> Result<RenderSettings> {
    let config = config::load_config(config::config_path().as_deref())?;
    let (fonts, warnings) = resolve_fonts(&font_database(), &merge_font_flags(args, config.fonts));
    for warning in warnings {
        eprintln!("kitmd: {warning}");
    }
    let (sizes, size_warnings) = sizes_from_config(&config.sizes);
    for warning in size_warnings {
        eprintln!("kitmd: {warning}");
    }
    let (spacing, spacing_warnings) = spacing_from_config(&config.spacing);
    for warning in spacing_warnings {
        eprintln!("kitmd: {warning}");
    }
    Ok(RenderSettings {
        width_cols: args.width_cols,
        theme: resolve_theme(
            args.theme,
            config.theme.as_deref(),
            args.output.is_some(),
            query_background_rgb,
        ),
        zoom: render_zoom(args.zoom),
        fonts,
        sizes,
        spacing,
        syntax_theme: args.syntax_theme.clone().or(config.syntax_theme),
    })
}

/// A size of zero breaks text layout and a negative one never finishes it, so
/// only finite positive multipliers are used.
fn sizes_from_config(config: &config::SizesConfig) -> (Sizes, Vec<String>) {
    let defaults = Sizes::default();
    let mut warnings = Vec::new();
    let mut pick = |name: &str, value: Option<f32>, default: f32| match value {
        Some(v) if v.is_finite() && v > 0.0 => v,
        Some(v) => {
            warnings.push(format!("sizes.{name} = {v} is not a positive number; using {default}"));
            default
        }
        None => default,
    };
    let sizes = Sizes {
        prose: pick("prose", config.prose, defaults.prose),
        h: [
            pick("h1", config.h1, defaults.h[0]),
            pick("h2", config.h2, defaults.h[1]),
            pick("h3", config.h3, defaults.h[2]),
            pick("h4", config.h4, defaults.h[3]),
            pick("h5", config.h5, defaults.h[4]),
            pick("h6", config.h6, defaults.h[5]),
        ],
    };
    (sizes, warnings)
}

/// Margins and gaps can be zero; list indent and line height must be positive
/// so nested items remain distinct and text lines do not collapse.
fn spacing_from_config(config: &config::SpacingConfig) -> (Spacing, Vec<String>) {
    let defaults = Spacing::default();
    let mut warnings = Vec::new();
    let mut pick = |name: &str, value: Option<f32>, default: f32, allow_zero: bool| match value {
        Some(v) if v.is_finite() && (if allow_zero { v >= 0.0 } else { v > 0.0 }) => v,
        Some(v) => {
            let kind = if allow_zero { "non-negative" } else { "positive" };
            warnings.push(format!("spacing.{name} = {v} is not a {kind} number; using {default}"));
            default
        }
        None => default,
    };
    let spacing = Spacing {
        page_margin: pick("page_margin", config.page_margin, defaults.page_margin, true),
        paragraph_gap: pick("paragraph_gap", config.paragraph_gap, defaults.paragraph_gap, true),
        list_item_gap: pick("list_item_gap", config.list_item_gap, defaults.list_item_gap, true),
        list_indent: pick("list_indent", config.list_indent, defaults.list_indent, false),
        line_height: pick("line_height", config.line_height, defaults.line_height, false),
    };
    (spacing, warnings)
}

/// Columns the page spans: `--width-cols` when given, never wider than the
/// terminal, and never narrower than `MIN_COLS`.
fn layout_cols(width_cols: Option<u16>, terminal_cols: u16) -> u16 {
    width_cols
        .unwrap_or(terminal_cols)
        .min(terminal_cols)
        .max(MIN_COLS)
}

fn build_layout(cols: u16, cell: (u32, u32), settings: &RenderSettings) -> Layout {
    let database = font_database();
    let metrics = |family: &str| {
        family_metrics(&database, family).unwrap_or_else(|| {
            eprintln!("kitmd: no metrics for font \"{family}\"; assuming defaults");
            crate::render::layout::FaceMetrics {
                advance_em: 0.6,
                x_height_em: 0.5,
            }
        })
    };
    let mono = metrics(&settings.fonts.mono);
    let prose = metrics(&settings.fonts.prose);
    let mono_px = mono_font_px(mono.advance_em, cell.0);
    Layout {
        cols,
        cell_width_px: cell.0,
        cell_height_px: cell.1,
        mono_px,
        prose_px: prose_font_px(mono_px, mono, prose, settings.sizes.prose),
        sizes: settings.sizes,
        spacing: settings.spacing,
    }
}

fn syntax_theme(settings: &RenderSettings, theme: ThemeMode) -> String {
    settings.syntax_theme.clone().unwrap_or_else(|| {
        match theme {
            ThemeMode::Dark => "base16-ocean.dark",
            ThemeMode::Light => "InspiredGitHub",
        }
        .to_string()
    })
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(Command::InitConfig) = args.command {
        let path = config::config_path().ok_or_else(|| {
            anyhow::anyhow!(
                "cannot determine config path: neither XDG_CONFIG_HOME nor HOME is set"
            )
        })?;
        let outcome = config::write_default_config(&path)?;
        if let Some(backup) = outcome.backup {
            println!("Backed up existing config to {}", backup.display());
        }
        println!("Wrote config to {}", outcome.path.display());
        return Ok(());
    }
    let settings = load_settings(&args)?;
    let output = args.output;
    if let Some(path) = output.as_deref() {
        ensure_output_parent(path)?;
    }
    let output_target = output
        .as_deref()
        .map(OutputTarget::Png)
        .unwrap_or(OutputTarget::Terminal);

    match args.file {
        Some(path) if path.to_str() == Some("-") => {
            let input_type = resolve_input_type(args.input_type, None);
            let content = read_stdin()?;
            render_content(
                &content,
                None,
                input_type,
                output_target,
                &settings,
            )?;
        }
        Some(path) => {
            if !path.exists() {
                anyhow::bail!("File not found: {}", path.display());
            }
            let input_type = resolve_input_type(args.input_type, Some(&path));
            let content = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let base_dir = path.parent();
            render_content(
                &content,
                base_dir,
                input_type,
                output_target,
                &settings,
            )?;
        }
        None => {
            if !atty::is(atty::Stream::Stdin) {
                let input_type = resolve_input_type(args.input_type, None);
                let content = read_stdin()?;
                render_content(
                    &content,
                    None,
                    input_type,
                    output_target,
                    &settings,
                )?;
            } else {
                eprintln!(
                    "Usage: kitmd [--input-type auto|markdown|mermaid] [--width-cols N] [--theme auto|dark|light] [--prose-font F] [--heading-font F] [--mono-font F] [--syntax-theme T] [--zoom RATIO] [--output FILE.png] <FILE|->\n       kitmd init-config"
                );
            }
        }
    }

    Ok(())
}

fn render_content(
    content: &str,
    base_dir: Option<&Path>,
    input_type: FileType,
    output: OutputTarget<'_>,
    settings: &RenderSettings,
) -> Result<()> {
    let RenderSettings {
        width_cols,
        theme,
        zoom,
        ..
    } = *settings;
    match output {
        OutputTarget::Terminal => {
            let mut stdout = io::stdout().lock();
            match input_type {
                FileType::Markdown => {
                    let geometry = TerminalGeometry::current();
                    let layout = build_layout(
                        layout_cols(width_cols, geometry.cols),
                        (geometry.cell_width_px, geometry.cell_height_px),
                        settings,
                    );
                    let options = MarkdownRenderOptions {
                        transparent: true,
                        max_block_height_px: max_terminal_block_height_px(
                            geometry.rows,
                            geometry.cell_height_px,
                        ),
                        ..MarkdownRenderOptions::new(layout, theme, settings.fonts.clone())
                    }
                    .with_zoom(zoom);
                    let code_style = CodeStyle {
                        left_pad_cols: layout.indent_cols(page_margin_px(&layout)),
                        syntax_theme: syntax_theme(settings, theme),
                        bar_color: {
                            let bar = RenderTheme::for_mode(theme).blockquote_bar;
                            (bar[0], bar[1], bar[2])
                        },
                    };
                    for block in render_markdown_document(content, base_dir, &options)? {
                        match block {
                            Block::Painted(image) => {
                                print_image(&mut stdout, RenderedImage::from_rgba_owned(image)?)?
                            }
                            Block::Code(code) => write_code_block(&mut stdout, &code, &code_style)?,
                        }
                    }
                }
                FileType::Mermaid => {
                    let options = MermaidRenderOptions {
                        theme,
                        zoom,
                        transparent: true,
                    };
                    let image = render_mermaid_png(content, &options)?;
                    print_image(&mut stdout, image)?;
                }
            }
            stdout.flush()?;
        }
        OutputTarget::Png(path) => match input_type {
            FileType::Markdown => {
                let cols = width_cols.unwrap_or(REFERENCE_COLS).max(MIN_COLS);
                let layout = build_layout(cols, REFERENCE_CELL, settings);
                let options = MarkdownRenderOptions::new(layout, theme, settings.fonts.clone())
                    .with_zoom(zoom);
                let image = render_markdown_document_image(content, base_dir, &options)?;
                let rendered = RenderedImage::from_rgba_owned(image)?;
                write_png_file(path, &rendered.png)?;
            }
            FileType::Mermaid => {
                let options = MermaidRenderOptions {
                    theme,
                    zoom,
                    transparent: false,
                };
                let image = render_mermaid_png(content, &options)?;
                write_png_file(path, &image.png)?;
            }
        },
    }
    Ok(())
}

fn read_stdin() -> Result<String> {
    let mut buffer = String::new();
    io::stdin()
        .read_to_string(&mut buffer)
        .context("failed to read stdin")?;
    Ok(buffer)
}

fn parse_zoom(value: &str) -> std::result::Result<f32, String> {
    let zoom: f32 = value
        .parse()
        .map_err(|_| format!("invalid zoom ratio: {value}"))?;
    if !zoom.is_finite() || zoom <= 0.0 {
        return Err("zoom must be a positive finite ratio".to_string());
    }
    if zoom > 16.0 {
        return Err("zoom must be 16 or less".to_string());
    }
    Ok(zoom)
}

fn parse_png_output_path(value: &str) -> std::result::Result<PathBuf, String> {
    let path = PathBuf::from(value);
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    {
        Ok(path)
    } else {
        Err("output file must have a .png extension".to_string())
    }
}

fn ensure_output_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if parent.as_os_str().is_empty() {
            return Ok(());
        }
        if !parent.exists() {
            anyhow::bail!(
                "output parent directory does not exist: {}",
                parent.display()
            );
        }
        if !parent.is_dir() {
            anyhow::bail!(
                "output parent path is not a directory: {}",
                parent.display()
            );
        }
    }
    Ok(())
}

fn write_png_file(path: &Path, png: &[u8]) -> Result<()> {
    ensure_output_parent(path)?;
    std::fs::write(path, png)
        .with_context(|| format!("failed to write PNG output {}", path.display()))
}

fn render_zoom(zoom_multiplier: f32) -> f32 {
    DEFAULT_RENDER_ZOOM * zoom_multiplier
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::*;

    fn temp_png_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("kitmd_{name}_{}_{}.png", std::process::id(), nanos))
    }

    #[test]
    fn detects_mermaid_extensions() {
        assert_eq!(detect_file_type(Path::new("a.mmd")), FileType::Mermaid);
        assert_eq!(detect_file_type(Path::new("a.mermaid")), FileType::Mermaid);
        assert_eq!(detect_file_type(Path::new("a.md")), FileType::Markdown);
        assert_eq!(detect_file_type(Path::new("a.unknown")), FileType::Markdown);
    }

    #[test]
    fn explicit_input_type_overrides_extension() {
        assert_eq!(
            resolve_input_type(InputType::Mermaid, Some(Path::new("a.md"))),
            FileType::Mermaid
        );
        assert_eq!(
            resolve_input_type(InputType::Auto, None),
            FileType::Markdown
        );
    }

    #[test]
    fn theme_flag_beats_config_and_config_beats_the_terminal() {
        let light_terminal = || Some((250, 250, 248));
        assert_eq!(
            resolve_theme(Some(ThemeArg::Dark), Some("light"), false, light_terminal),
            ThemeMode::Dark
        );
        assert_eq!(resolve_theme(None, Some("dark"), false, light_terminal), ThemeMode::Dark);
        assert_eq!(resolve_theme(None, None, false, light_terminal), ThemeMode::Light);
        assert_eq!(resolve_theme(None, Some("auto"), false, light_terminal), ThemeMode::Light);
    }

    #[test]
    fn auto_theme_is_dark_when_the_terminal_does_not_answer_or_for_a_png() {
        assert_eq!(resolve_theme(None, None, false, || None), ThemeMode::Dark);
        assert_eq!(
            resolve_theme(Some(ThemeArg::Auto), None, true, || Some((255, 255, 255))),
            ThemeMode::Dark
        );
    }

    #[test]
    fn sizes_that_are_not_positive_numbers_fall_back_to_the_defaults_with_a_warning() {
        let config = config::SizesConfig {
            prose: Some(0.0),
            h1: Some(-1.0),
            h2: Some(f32::NAN),
            h3: Some(f32::INFINITY),
            ..config::SizesConfig::default()
        };
        let (sizes, warnings) = sizes_from_config(&config);
        let defaults = Sizes::default();
        assert_eq!(sizes.prose, defaults.prose);
        assert_eq!(&sizes.h[..3], &defaults.h[..3]);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(warnings[0].contains("prose"));
    }

    #[test]
    fn valid_sizes_are_used_as_given() {
        let config = config::SizesConfig {
            h4: Some(1.5),
            ..config::SizesConfig::default()
        };
        let (sizes, warnings) = sizes_from_config(&config);
        assert_eq!(sizes.h[3], 1.5);
        assert!(warnings.is_empty());
    }

    #[test]
    fn spacing_values_out_of_range_fall_back_to_defaults_with_a_warning() {
        let config = config::SpacingConfig {
            page_margin: Some(-0.1),
            paragraph_gap: Some(-1.0),
            list_item_gap: Some(f32::NAN),
            list_indent: Some(0.0),
            line_height: Some(-1.0),
        };
        let (spacing, warnings) = spacing_from_config(&config);
        let defaults = Spacing::default();
        assert_eq!(spacing, defaults);
        assert_eq!(warnings.len(), 5, "{warnings:?}");

        let inf_config = config::SpacingConfig {
            page_margin: Some(f32::INFINITY),
            ..config::SpacingConfig::default()
        };
        let (spacing, warnings) = spacing_from_config(&inf_config);
        assert_eq!(spacing.page_margin, defaults.page_margin);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn zero_margins_and_gaps_are_accepted() {
        let config = config::SpacingConfig {
            page_margin: Some(0.0),
            paragraph_gap: Some(0.0),
            list_item_gap: Some(0.0),
            ..config::SpacingConfig::default()
        };
        let (spacing, warnings) = spacing_from_config(&config);
        assert_eq!(spacing.page_margin, 0.0);
        assert_eq!(spacing.paragraph_gap, 0.0);
        assert_eq!(spacing.list_item_gap, 0.0);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn font_flags_override_the_config_file() {
        let args =
            Args::try_parse_from(["kitmd", "--mono-font", "X", "--prose-font", "P", "a.md"]).unwrap();
        let config = config::FontsConfig {
            prose: Some("Q".to_string()),
            heading: Some("H".to_string()),
            mono: Some("Y".to_string()),
        };
        let merged = merge_font_flags(&args, config);
        assert_eq!(merged.mono.as_deref(), Some("X"));
        assert_eq!(merged.prose.as_deref(), Some("P"));
        assert_eq!(merged.heading.as_deref(), Some("H"));
    }

    #[test]
    fn page_width_follows_the_terminal_unless_a_narrower_width_is_given() {
        assert_eq!(layout_cols(None, 149), 149);
        assert_eq!(layout_cols(Some(80), 149), 80);
        assert_eq!(layout_cols(Some(300), 149), 149);
        assert_eq!(layout_cols(None, 5), MIN_COLS);
    }

    #[test]
    fn parses_positive_zoom_ratio() {
        assert_eq!(parse_zoom("1.5").unwrap(), 1.5);
        assert_eq!(parse_zoom("0.5").unwrap(), 0.5);
        assert!(parse_zoom("0").is_err());
        assert!(parse_zoom("nan").is_err());
    }

    #[test]
    fn parses_png_output_path() {
        assert_eq!(
            parse_png_output_path("out.png").unwrap(),
            PathBuf::from("out.png")
        );
        assert_eq!(
            parse_png_output_path("OUT.PNG").unwrap(),
            PathBuf::from("OUT.PNG")
        );
        assert!(parse_png_output_path("out.svg").is_err());
        assert!(parse_png_output_path("out").is_err());
        assert!(parse_png_output_path("out.jpeg").is_err());
    }

    #[test]
    fn parses_short_and_long_output_args() {
        let short = Args::try_parse_from(["kitmd", "-o", "out.png", "diagram.mmd"]).unwrap();
        assert_eq!(short.output.as_deref(), Some(Path::new("out.png")));

        let long = Args::try_parse_from(["kitmd", "--output", "out.png", "diagram.mmd"]).unwrap();
        assert_eq!(long.output.as_deref(), Some(Path::new("out.png")));
    }

    #[test]
    fn parses_init_config_subcommand_without_breaking_file_args() {
        let init = Args::try_parse_from(["kitmd", "init-config"]).unwrap();
        assert_eq!(init.command, Some(Command::InitConfig));
        assert!(init.file.is_none());

        let file = Args::try_parse_from(["kitmd", "README.md"]).unwrap();
        assert!(file.command.is_none());
        assert_eq!(file.file.as_deref(), Some(Path::new("README.md")));

        let stdin = Args::try_parse_from(["kitmd", "-"]).unwrap();
        assert!(stdin.command.is_none());
        assert_eq!(stdin.file.as_deref(), Some(Path::new("-")));
    }

    #[test]
    fn cli_defaults_zoom_multiplier_to_one() {
        let args = Args::try_parse_from(["kitmd", "diagram.mmd"]).unwrap();
        assert_eq!(args.zoom, 1.0);
    }

    #[test]
    fn zoom_multiplier_is_relative_to_default_render_zoom() {
        assert_eq!(render_zoom(1.0), 2.0);
        assert_eq!(render_zoom(0.5), 1.0);
        assert_eq!(render_zoom(1.5), 3.0);
    }

    #[test]
    fn writes_mermaid_output_png_file() {
        let file = temp_png_path("mermaid");
        render_content(
            "flowchart LR\nA-->B",
            None,
            FileType::Mermaid,
            OutputTarget::Png(&file),
            &RenderSettings::default(),
        )
        .unwrap();

        assert!(file.exists());
        let decoded = image::open(&file).unwrap().to_rgba8();
        assert!(decoded.width() > 0);
        assert!(decoded.height() > 0);
        let _ = fs::remove_file(file);
    }

    #[test]
    fn writes_markdown_output_at_default_width() {
        let file = temp_png_path("markdown_default_width");
        render_content(
            "# Title\n\nA short paragraph.",
            None,
            FileType::Markdown,
            OutputTarget::Png(&file),
            &RenderSettings::default(),
        )
        .unwrap();

        let decoded = image::open(&file).unwrap().to_rgba8();
        assert_eq!(decoded.width(), 2040);
        let _ = fs::remove_file(file);
    }

    #[test]
    fn png_output_paints_code_blocks_on_an_opaque_page() {
        let render = |content: &str, name: &str| {
            let file = temp_png_path(name);
            render_content(
                content,
                None,
                FileType::Markdown,
                OutputTarget::Png(&file),
                &RenderSettings::default(),
            )
            .unwrap();
            let decoded = image::open(&file).unwrap().to_rgba8();
            let _ = fs::remove_file(file);
            decoded
        };
        let with_code = render("para\n\n```rust\nfn x() {}\n```\n", "with_code");
        let without_code = render("para\n", "without_code");
        assert_eq!(with_code.width(), 2040);
        assert_eq!(with_code.get_pixel(0, 0)[3], 255);
        assert!(with_code.height() > without_code.height());
    }
}
