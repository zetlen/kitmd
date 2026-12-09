use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use comrak::{
    Arena, Options,
    nodes::{AstNode, ListType, NodeLink, NodeValue, TableAlignment},
    parse_document,
};
use image::RgbaImage;

use crate::render::{
    code::CodeBlock,
    fonts::FontSet,
    layout::{Layout, pad_to_rows},
    image_renderer::{
        Canvas, RenderTheme, TextBlockOptions, TextRenderer, TextSpan, TextStyle,
        ThemeMode, resize_to_exact_width, resize_to_width, rgba,
    },
    mermaid::{MermaidRenderOptions, rasterize_svg, render_error_block, render_mermaid_image},
};

/// The pixel constants in this file were tuned for paragraphs drawn at this
/// size. Each is scaled by `prose_px / DESIGN_PROSE_PX` to keep the proportions.
const DESIGN_PROSE_PX: f32 = 28.5;
/// Explicit image widths are read as pixels on a page this wide.
const DESIGN_PAGE_WIDTH_PX: f32 = 2040.0;
/// Cap merged painted blocks at a reasonable image height so long documents
/// without code blocks still split cleanly at block boundaries.
const MAX_MERGED_BLOCK_HEIGHT_PX: u32 = 4096;

#[derive(Debug, Clone)]
pub struct MarkdownRenderOptions {
    pub layout: Layout,
    pub theme: ThemeMode,
    pub zoom: f32,
    /// Terminal output leaves the page clear so the terminal's own background shows through.
    pub transparent: bool,
    pub fonts: FontSet,
    pub max_block_height_px: u32,
}

impl MarkdownRenderOptions {
    pub fn new(layout: Layout, theme: ThemeMode, fonts: FontSet) -> Self {
        Self {
            layout,
            theme,
            zoom: 2.0,
            transparent: false,
            fonts,
            max_block_height_px: MAX_MERGED_BLOCK_HEIGHT_PX,
        }
    }

    pub fn with_zoom(mut self, zoom: f32) -> Self {
        self.zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ParagraphUnit {
    Text(TextSpan),
    Image {
        url: String,
        alt: String,
        width_px: Option<u32>,
    },
}

/// Left margin of painted text, which code printed as terminal text lines up with.
pub fn page_margin_px(layout: &Layout) -> u32 {
    (layout.prose_px * layout.spacing.page_margin).round() as u32
}

/// Caps a terminal image inside the viewport so cursor advancement never
/// clamps above the bottom of the image, while staying under texture limits.
pub fn max_terminal_block_height_px(rows: u16, cell_height_px: u32) -> u32 {
    let max_rows = u32::from(rows.saturating_sub(2).max(1));
    max_rows
        .saturating_mul(cell_height_px.max(1))
        .min(MAX_MERGED_BLOCK_HEIGHT_PX)
}

/// One unit of output: a painted image, or code printed as terminal text.
pub enum Block {
    Painted(RgbaImage),
    Code(CodeBlock),
}

impl std::fmt::Debug for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Block::Painted(image) => write!(f, "Painted({}x{})", image.width(), image.height()),
            Block::Code(code) => f.debug_tuple("Code").field(code).finish(),
        }
    }
}

/// Blocks for the terminal. Consecutive painted blocks are merged into one image
/// before padding to whole cell rows, so individual paragraphs and bullets do not
/// pay a per-block rounding tax.
pub fn render_markdown_document(
    input: &str,
    base_dir: Option<&Path>,
    options: &MarkdownRenderOptions,
) -> Result<Vec<Block>> {
    let (blocks, renderer) = parse_blocks(input, base_dir, options)?;
    Ok(coalesce_painted_blocks(
        blocks,
        options.layout.page_width_px(),
        options.layout.cell_height_px,
        renderer.page_bg(),
        options.max_block_height_px.max(1),
    ))
}

/// One opaque image for a PNG file. Code blocks are painted, because a file
/// has no terminal to print them.
pub fn render_markdown_document_image(
    input: &str,
    base_dir: Option<&Path>,
    options: &MarkdownRenderOptions,
) -> Result<RgbaImage> {
    let options = MarkdownRenderOptions {
        transparent: false,
        ..options.clone()
    };
    let (blocks, mut renderer) = parse_blocks(input, base_dir, &options)?;
    let mut images: Vec<RgbaImage> = blocks
        .into_iter()
        .map(|block| match block {
            Block::Painted(image) => image,
            Block::Code(code) => renderer.code_block(&code.text),
        })
        .collect();
    if images.is_empty() {
        images.push(spacer(renderer.page_width(), 1, renderer.page_bg()));
    }
    Ok(blocks_to_image(images, renderer.page_width(), renderer.page_bg()))
}

#[cfg(test)]
fn render_markdown_blocks(
    input: &str,
    base_dir: Option<&Path>,
    options: &MarkdownRenderOptions,
) -> Result<Vec<Block>> {
    Ok(parse_blocks(input, base_dir, options)?.0)
}

fn parse_blocks(
    input: &str,
    base_dir: Option<&Path>,
    options: &MarkdownRenderOptions,
) -> Result<(Vec<Block>, MarkdownRenderer)> {
    let arena = Arena::new();
    let input = preprocess_markdown_image_width_syntax(input);
    let root = parse_document(&arena, &input, &comrak_options());
    let theme = RenderTheme::for_mode(options.theme);
    let mut renderer =
        MarkdownRenderer::new(options.clone(), theme, base_dir.map(Path::to_path_buf));
    let mut blocks = Vec::new();
    for child in root.children() {
        renderer.render_block(child, &mut blocks)?;
    }
    Ok((blocks, renderer))
}

fn coalesce_painted_blocks(
    blocks: Vec<Block>,
    width: u32,
    cell_height_px: u32,
    background: image::Rgba<u8>,
    max_height_px: u32,
) -> Vec<Block> {
    let mut out = Vec::with_capacity(blocks.len());
    let mut pending: Vec<RgbaImage> = Vec::new();
    let mut pending_height: u32 = 0;

    let flush = |pending: &mut Vec<RgbaImage>,
                 pending_height: &mut u32,
                 out: &mut Vec<Block>| {
        if pending.is_empty() {
            return;
        }
        let combined = if pending.len() == 1 {
            pending.pop().unwrap()
        } else {
            blocks_to_image(std::mem::take(pending), width, background)
        };
        *pending_height = 0;
        out.push(Block::Painted(pad_rows(
            combined,
            cell_height_px,
            background,
        )));
    };

    for block in blocks {
        match block {
            Block::Painted(image) => {
                if !pending.is_empty()
                    && pending_height.saturating_add(image.height()) > max_height_px
                {
                    flush(&mut pending, &mut pending_height, &mut out);
                }
                pending_height = pending_height.saturating_add(image.height());
                pending.push(image);
            }
            Block::Code(code) => {
                flush(&mut pending, &mut pending_height, &mut out);
                out.push(Block::Code(code));
            }
        }
    }
    flush(&mut pending, &mut pending_height, &mut out);
    out
}

fn pad_rows(image: RgbaImage, cell_height_px: u32, background: image::Rgba<u8>) -> RgbaImage {
    let height = pad_to_rows(image.height(), cell_height_px);
    if height == image.height() {
        return image;
    }
    let mut canvas = Canvas::new(image.width(), height, background);
    canvas.overlay(0, 0, &image);
    canvas.into_image()
}

fn comrak_options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.tasklist = true;
    options.extension.autolink = true;
    options.extension.tagfilter = true;
    options
}

/// Where a block sits: inside how many quotes, and how far list items indent it.
#[derive(Debug, Clone, Copy, Default)]
struct Placement {
    indent_px: u32,
    quote_depth: u8,
    in_list: bool,
}

struct MarkdownRenderer {
    ctx: Placement,
    options: MarkdownRenderOptions,
    theme: RenderTheme,
    base_dir: Option<PathBuf>,
    text: TextRenderer,
}

impl MarkdownRenderer {
    fn new(options: MarkdownRenderOptions, theme: RenderTheme, base_dir: Option<PathBuf>) -> Self {
        let fonts = options.fonts.clone();
        Self {
            ctx: Placement::default(),
            options,
            theme,
            base_dir,
            text: TextRenderer::new(fonts),
        }
    }

    fn page_bg(&self) -> image::Rgba<u8> {
        if self.options.transparent {
            rgba(0, 0, 0, 0)
        } else {
            self.theme.background
        }
    }


    /// Width available to the current block: the page minus quote bars and list indent.
    fn page_width(&self) -> u32 {
        self.options
            .layout
            .page_width_px()
            .saturating_sub(self.inset_px())
            .max(self.px(240))
    }

    fn cell_width(&self) -> u32 {
        self.options.layout.cell_width_px.max(1)
    }

    /// Two cells per quote level, matching the `▎ ` that code rows print.
    fn quote_step_px(&self) -> u32 {
        2 * self.cell_width()
    }

    /// One list level, rounded to whole cells so code in an item lines up with its text.
    fn list_indent_px(&self) -> u32 {
        let raw = self.gap_px(self.options.layout.spacing.list_indent).max(1);
        u32::from(self.options.layout.indent_cols(raw)) * self.cell_width()
    }

    fn inset_px(&self) -> u32 {
        u32::from(self.ctx.quote_depth) * self.quote_step_px() + self.ctx.indent_px
    }

    fn push_painted(&self, blocks: &mut Vec<Block>, image: RgbaImage) {
        blocks.push(Block::Painted(self.place(image)));
    }

    /// Moves the block right by the current inset and draws one bar per enclosing quote.
    fn place(&self, image: RgbaImage) -> RgbaImage {
        let inset = self.inset_px();
        if inset == 0 {
            return image;
        }
        let mut canvas = Canvas::new(
            self.options.layout.page_width_px(),
            image.height(),
            self.page_bg(),
        );
        canvas.overlay(inset as i32, 0, &image);
        let margin = page_margin_px(&self.options.layout);
        // ponytail: bars sit left of any list indent, like code rows print them;
        // a quote inside a list item shows its bar at the page margin.
        for level in 0..u32::from(self.ctx.quote_depth) {
            canvas.fill_rect(
                (margin + level * self.quote_step_px()) as i32,
                0,
                self.px(4).max(2),
                image.height(),
                self.theme.blockquote_bar,
            );
        }
        canvas.into_image()
    }

    fn code(&self, language: Option<String>, text: &str) -> Block {
        Block::Code(CodeBlock {
            language,
            text: text.to_string(),
            indent_cols: self.options.layout.indent_cols(self.ctx.indent_px),
            quote_depth: self.ctx.quote_depth,
        })
    }

    /// Scales a pixel constant tuned at `DESIGN_PROSE_PX`.
    fn scale(&self) -> f32 {
        self.options.layout.prose_px / DESIGN_PROSE_PX
    }

    fn px(&self, design_px: u32) -> u32 {
        (design_px as f32 * self.scale()).round() as u32
    }

    fn font_px(&self, design_size: f32) -> f32 {
        (design_size + 2.0) * 1.5 * self.scale()
    }

    fn page_margin_px(&self) -> u32 {
        page_margin_px(&self.options.layout)
    }

    fn gap_px(&self, em: f32) -> u32 {
        (self.options.layout.prose_px * em).round() as u32
    }

    fn split_gap(gap: u32) -> (u32, u32) {
        let top = gap / 2;
        (top, gap - top)
    }

    fn line_height_for(&self, font_size: f32) -> f32 {
        font_size * self.options.layout.spacing.line_height
    }

    /// Inline code is drawn this much larger than the text around it, so in a
    /// paragraph it is exactly the monospace size that matches the terminal.
    fn code_scale(&self) -> f32 {
        self.options.layout.mono_px / self.options.layout.prose_px
    }

    /// Quoted text is muted, as a quote's only cue besides its bar.
    fn text_color(&self) -> image::Rgba<u8> {
        if self.ctx.quote_depth > 0 {
            self.theme.muted_text
        } else {
            self.theme.text
        }
    }

    fn content_width(&self) -> u32 {
        self.page_width()
            .saturating_sub(self.page_margin_px().saturating_mul(2))
            .max(120)
    }

    fn render_block<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        blocks: &mut Vec<Block>,
    ) -> Result<()> {
        match &node.data.borrow().value {
            NodeValue::Heading(heading) => {
                let mut units = Vec::new();
                let mut style = TextStyle {
                    bold: true,
                    ..TextStyle::default()
                };
                collect_inline_children(node, &mut style, &mut units);
                let mut spans = text_units_only(units);
                for span in &mut spans {
                    span.style.bold = true;
                }
                let font_size = self.options.layout.heading_px(heading.level);
                let para_gap = self.options.layout.spacing.paragraph_gap;
                let image = self.text_block(
                    spans,
                    font_size,
                    self.line_height_for(font_size),
                    self.page_margin_px(),
                    self.gap_px(para_gap * 0.9),
                    self.gap_px(para_gap * 0.35),
                    true,
                );
                self.push_painted(blocks, image);
            }
            NodeValue::Paragraph => {
                let mut units = Vec::new();
                collect_inline_children(node, &mut TextStyle::default(), &mut units);
                self.render_paragraph_units(units, blocks)?;
            }
            NodeValue::CodeBlock(code) => {
                if code.info.trim().eq_ignore_ascii_case("mermaid") {
                    let image = self.render_mermaid_block(&code.literal);
                    self.push_painted(blocks, image);
                } else {
                    let language = code.info.split_whitespace().next().map(str::to_string);
                    blocks.push(self.code(language, &code.literal));
                }
            }
            NodeValue::ThematicBreak => {
                let image = self.rule_block();
                self.push_painted(blocks, image);
            }
            NodeValue::Table(table) => {
                let image = self.table_block(node, &table.alignments)?;
                self.push_painted(blocks, image);
            }
            NodeValue::BlockQuote => {
                let saved = self.ctx;
                self.ctx.quote_depth = saved.quote_depth.saturating_add(1);
                let result = node
                    .children()
                    .try_for_each(|child| self.render_block(child, blocks));
                self.ctx = saved;
                result?;
            }
            NodeValue::List(list) => self.render_list(node, *list, blocks)?,
            NodeValue::HtmlBlock(html) => {
                if is_html_comment(&html.literal) {
                    return Ok(());
                }
                if let Some(image) = parse_html_image(&html.literal) {
                    let image = self.image_block(&image.url, &image.alt, image.width_px);
                    self.push_painted(blocks, image);
                } else {
                    blocks.push(self.code(None, &html.literal));
                }
            }
            NodeValue::Document => {
                for child in node.children() {
                    self.render_block(child, blocks)?;
                }
            }
            _ => {
                for child in node.children() {
                    self.render_block(child, blocks)?;
                }
            }
        }
        Ok(())
    }

    fn render_paragraph_units(
        &mut self,
        units: Vec<ParagraphUnit>,
        blocks: &mut Vec<Block>,
    ) -> Result<()> {
        let mut pending_text = Vec::new();
        for unit in units {
            match unit {
                ParagraphUnit::Text(span) => pending_text.push(span),
                ParagraphUnit::Image { url, alt, width_px } => {
                    if !pending_text.is_empty() {
                        let image = self.paragraph_block(std::mem::take(&mut pending_text));
                        self.push_painted(blocks, image);
                    }
                    let image = self.image_block(&url, &alt, width_px);
                    self.push_painted(blocks, image);
                }
            }
        }
        if !pending_text.is_empty() {
            let image = self.paragraph_block(pending_text);
            self.push_painted(blocks, image);
        }
        Ok(())
    }

    fn render_list<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        list: comrak::nodes::NodeList,
        blocks: &mut Vec<Block>,
    ) -> Result<()> {
        let mut ordinal = list.start.max(1);
        for item in node.children() {
            let marker = match list.list_type {
                ListType::Bullet => "\u{2022}".to_string(),
                ListType::Ordered => {
                    let marker = format!("{ordinal}.");
                    ordinal += 1;
                    marker
                }
            };
            let start = blocks.len();
            let saved = self.ctx;
            self.ctx = Placement {
                indent_px: saved.indent_px + self.list_indent_px(),
                in_list: true,
                ..saved
            };
            let result = item
                .children()
                .try_for_each(|child| self.render_block(child, blocks));
            self.ctx = saved;
            result?;

            // The marker hangs in the indent left of the item's first painted block.
            let marker = self.marker_block(&marker);
            let marker = self.place(marker);
            match blocks.get_mut(start) {
                Some(Block::Painted(first)) => image::imageops::overlay(first, &marker, 0, 0),
                _ => blocks.insert(start, Block::Painted(marker)),
            }
        }
        Ok(())
    }

    fn marker_block(&mut self, marker: &str) -> RgbaImage {
        let spans = vec![TextSpan {
            text: marker.to_string(),
            style: TextStyle {
                bold: true,
                ..TextStyle::default()
            },
        }];
        let mut options = self.list_text_options();
        // Clear, so laying it over the item's first block covers only the glyphs.
        options.background = rgba(0, 0, 0, 0);
        self.text.render_text_block(&spans, &options)
    }

    fn render_mermaid_block(&mut self, source: &str) -> RgbaImage {
        match render_mermaid_image(
            source,
            &MermaidRenderOptions {
                theme: self.options.theme,
                zoom: self.options.zoom,
                transparent: self.options.transparent,
            },
        ) {
            Ok(image) => self.framed_image_block(resize_to_width(&image, self.content_width())),
            Err(error) => {
                render_error_block(source, &error, self.page_width(), self.options.theme)
            }
        }
    }

    fn paragraph_block(&mut self, spans: Vec<TextSpan>) -> RgbaImage {
        if self.ctx.in_list {
            let options = self.list_text_options();
            return self.text.render_text_block(&normalize_spans(spans), &options);
        }
        let font_size = self.options.layout.prose_px;
        let (pad_top, pad_bottom) =
            Self::split_gap(self.gap_px(self.options.layout.spacing.paragraph_gap));
        self.text_block(
            spans,
            font_size,
            self.line_height_for(font_size),
            self.page_margin_px(),
            pad_top,
            pad_bottom,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn text_block(
        &mut self,
        spans: Vec<TextSpan>,
        font_size: f32,
        line_height: f32,
        padding_x: u32,
        padding_top: u32,
        padding_bottom: u32,
        heading: bool,
    ) -> RgbaImage {
        self.text.render_text_block(
            &normalize_spans(spans),
            &TextBlockOptions {
                width: self.page_width(),
                padding_x,
                padding_top,
                padding_bottom,
                font_size,
                line_height,
                background: self.page_bg(),
                default_color: self.text_color(),
                link_color: self.theme.link,
                code_color: self.theme.code_text,
                code_background: self.theme.code_bg,
                heading,
                code_scale: self.code_scale(),
            },
        )
    }

    /// List items are drawn tighter and slightly smaller than paragraphs.
    fn list_text_options(&self) -> TextBlockOptions {
        let font_size = self.font_px(16.0);
        let (padding_top, padding_bottom) =
            Self::split_gap(self.gap_px(self.options.layout.spacing.list_item_gap));
        TextBlockOptions {
            width: self.page_width(),
            padding_x: self.page_margin_px(),
            padding_top,
            padding_bottom,
            font_size,
            line_height: self.line_height_for(font_size),
            background: self.page_bg(),
            default_color: self.text_color(),
            link_color: self.theme.link,
            code_color: self.theme.code_text,
            code_background: self.theme.code_bg,
            heading: false,
            code_scale: self.code_scale(),
        }
    }

    fn code_block(&mut self, literal: &str) -> RgbaImage {
        let spans = code_block_spans(literal);
        let font_size = self.font_px(15.0);
        self.text.render_text_block(
            &spans,
            &TextBlockOptions {
                width: self.page_width(),
                padding_x: self.page_margin_px(),
                padding_top: self.px(10),
                padding_bottom: self.px(10),
                font_size,
                line_height: self.line_height_for(font_size),
                background: self.theme.code_bg,
                default_color: self.theme.text,
                link_color: self.theme.link,
                code_color: self.theme.code_text,
                code_background: self.theme.code_bg,
                heading: false,
                code_scale: self.code_scale(),
            },
        )
    }

    fn rule_block(&self) -> RgbaImage {
        let thickness = self.px(2).max(1);
        let (pad_top, pad_bottom) =
            Self::split_gap(self.gap_px(self.options.layout.spacing.paragraph_gap).max(self.px(8)));
        let mut canvas = Canvas::new(
            self.page_width(),
            pad_top + thickness + pad_bottom,
            self.page_bg(),
        );
        canvas.fill_rect(
            self.page_margin_px() as i32,
            pad_top as i32,
            self.content_width(),
            thickness,
            self.theme.border,
        );
        canvas.into_image()
    }

    fn table_block<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        alignments: &[TableAlignment],
    ) -> Result<RgbaImage> {
        let rows = table_rows(node);
        if rows.is_empty() {
            return Ok(spacer(self.page_width(), 1, self.page_bg()));
        }

        let column_count = rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(alignments.len());
        if column_count == 0 {
            return Ok(spacer(self.page_width(), 1, self.page_bg()));
        }

        let available = self.content_width().saturating_sub(column_count as u32 + 1);
        let mut widths = measured_column_widths(&rows, column_count, available);
        let total_width: u32 = widths.iter().sum::<u32>() + column_count as u32 + 1;
        if total_width > self.content_width() {
            widths = vec![available / column_count as u32; column_count];
        }

        let mut rendered_rows = Vec::new();
        let mut table_height = 1u32;
        for row in &rows {
            let mut cells = Vec::new();
            let mut row_height = 0u32;
            for col in 0..column_count {
                let spans = row.get(col).cloned().unwrap_or_default();
                let font_size = self.font_px(14.0);
                let cell = self.text.render_text_block(
                    &normalize_spans(spans),
                    &TextBlockOptions {
                        width: widths[col],
                        padding_x: self.px(8),
                        padding_top: self.px(5),
                        padding_bottom: self.px(5),
                        font_size,
                        line_height: self.line_height_for(font_size),
                        background: if rendered_rows.is_empty() {
                            self.theme.table_header_bg
                        } else {
                            self.page_bg()
                        },
                        default_color: self.theme.text,
                        link_color: self.theme.link,
                        code_color: self.theme.code_text,
                        code_background: self.theme.code_bg,
                        heading: false,
                        code_scale: self.code_scale(),
                    },
                );
                row_height = row_height.max(cell.height());
                cells.push(cell);
            }
            table_height += row_height + 1;
            rendered_rows.push((cells, row_height));
        }

        let table_width: u32 = widths.iter().sum::<u32>() + column_count as u32 + 1;
        let left = self.page_margin_px() as i32;
        let (pad_top, pad_bottom) =
            Self::split_gap(self.gap_px(self.options.layout.spacing.paragraph_gap));
        let mut canvas = Canvas::new(
            self.page_width(),
            table_height + pad_top + pad_bottom,
            self.page_bg(),
        );
        let mut y = pad_top as i32;
        canvas.fill_rect(left, y, table_width, table_height, self.page_bg());
        canvas.stroke_rect(left, y, table_width, table_height, self.theme.border);
        y += 1;
        for (row_idx, (cells, row_height)) in rendered_rows.iter().enumerate() {
            let mut x = left + 1;
            for (col_idx, cell) in cells.iter().enumerate() {
                let cell_bg = if row_idx == 0 {
                    self.theme.table_header_bg
                } else {
                    self.page_bg()
                };
                canvas.fill_rect(x, y, widths[col_idx], *row_height, cell_bg);
                canvas.overlay(x, y, cell);
                x += widths[col_idx] as i32;
                canvas.fill_rect(x, y - 1, 1, *row_height + 2, self.theme.border);
                x += 1;
            }
            y += *row_height as i32;
            canvas.fill_rect(left, y, table_width, 1, self.theme.border);
            y += 1;
        }
        Ok(canvas.into_image())
    }

    fn image_block(&mut self, url: &str, alt: &str, width_px: Option<u32>) -> RgbaImage {
        match load_markdown_image(url, self.base_dir.as_deref(), self.options.theme) {
            Ok(image) => {
                let content_width = self.content_width();
                let image = if let Some(width) = width_px {
                    let width = (width as f32 * self.page_width() as f32 / DESIGN_PAGE_WIDTH_PX)
                        .round() as u32;
                    resize_to_exact_width(&image, width.min(content_width).max(1))
                } else {
                    resize_to_width(&image, content_width)
                };
                self.framed_image_block(image)
            }
            Err(error) => self.placeholder_block(alt, &error.to_string()),
        }
    }

    fn framed_image_block(&self, image: RgbaImage) -> RgbaImage {
        let (pad_top, pad_bottom) =
            Self::split_gap(self.gap_px(self.options.layout.spacing.paragraph_gap));
        let mut canvas = Canvas::new(
            self.page_width(),
            image.height().saturating_add(pad_top + pad_bottom),
            self.page_bg(),
        );
        let x = self.page_margin_px() as i32
            + (self.content_width().saturating_sub(image.width()) / 2) as i32;
        canvas.overlay(x, pad_top as i32, &image);
        canvas.into_image()
    }

    fn placeholder_block(&mut self, alt: &str, message: &str) -> RgbaImage {
        let text = vec![
            TextSpan {
                text: if alt.is_empty() {
                    "Image unavailable\n".to_string()
                } else {
                    format!("Image unavailable: {alt}\n")
                },
                style: TextStyle {
                    bold: true,
                    ..TextStyle::default()
                },
            },
            TextSpan {
                text: message.to_string(),
                style: TextStyle {
                    code: true,
                    ..TextStyle::default()
                },
            },
        ];
        let font_size = self.font_px(15.0);
        self.text.render_text_block(
            &text,
            &TextBlockOptions {
                width: self.page_width(),
                padding_x: self.page_margin_px(),
                padding_top: self.px(10),
                padding_bottom: self.px(10),
                font_size,
                line_height: self.line_height_for(font_size),
                background: self.theme.error_bg,
                default_color: self.theme.error_text,
                link_color: self.theme.link,
                code_color: self.theme.error_text,
                code_background: rgba(0, 0, 0, 20),
                heading: false,
                code_scale: self.code_scale(),
            },
        )
    }
}

fn collect_inline_children<'a>(
    parent: &'a AstNode<'a>,
    style: &mut TextStyle,
    units: &mut Vec<ParagraphUnit>,
) {
    for child in parent.children() {
        match &child.data.borrow().value {
            NodeValue::HtmlInline(tag) if tag.eq_ignore_ascii_case("<small>") => {
                style.scale *= 0.78;
            }
            NodeValue::HtmlInline(tag) if tag.eq_ignore_ascii_case("</small>") => {
                style.scale /= 0.78;
            }
            NodeValue::HtmlInline(tag) if tag.eq_ignore_ascii_case("<big>") => {
                style.scale *= 1.25;
            }
            NodeValue::HtmlInline(tag) if tag.eq_ignore_ascii_case("</big>") => {
                style.scale /= 1.25;
            }
            _ => collect_inline_node(child, style, units),
        }
    }
}

fn collect_inline_node<'a>(
    node: &'a AstNode<'a>,
    style: &TextStyle,
    units: &mut Vec<ParagraphUnit>,
) {
    match &node.data.borrow().value {
        NodeValue::Text(text) => units.push(ParagraphUnit::Text(TextSpan {
            text: text.clone().into_owned(),
            style: style.clone(),
        })),
        NodeValue::Code(code) => {
            let mut style = style.clone();
            style.code = true;
            units.push(ParagraphUnit::Text(TextSpan {
                text: code.literal.clone(),
                style,
            }));
        }
        NodeValue::SoftBreak => units.push(ParagraphUnit::Text(TextSpan {
            text: " ".to_string(),
            style: style.clone(),
        })),
        NodeValue::LineBreak => units.push(ParagraphUnit::Text(TextSpan {
            text: "\n".to_string(),
            style: style.clone(),
        })),
        NodeValue::Strong => {
            let mut next = style.clone();
            next.bold = true;
            collect_inline_children(node, &mut next, units);
        }
        NodeValue::Emph => {
            let mut next = style.clone();
            next.italic = true;
            collect_inline_children(node, &mut next, units);
        }
        NodeValue::Strikethrough => {
            let mut next = style.clone();
            next.strike = true;
            collect_inline_children(node, &mut next, units);
        }
        NodeValue::Link(_) => {
            let mut next = style.clone();
            next.link = true;
            collect_inline_children(node, &mut next, units);
        }
        NodeValue::Image(link) => {
            let spec = parse_markdown_image_spec(&link.url);
            units.push(ParagraphUnit::Image {
                url: spec.url,
                alt: plain_text(node),
                width_px: spec.width_px,
            });
        }
        NodeValue::HtmlInline(tag) => {
            if is_html_comment(tag) {
                return;
            }
            if let Some(image) = parse_html_image(tag) {
                units.push(ParagraphUnit::Image {
                    url: image.url,
                    alt: image.alt,
                    width_px: image.width_px,
                });
                return;
            }
            units.push(ParagraphUnit::Text(TextSpan {
                text: tag.clone(),
                style: style.clone(),
            }));
        }
        NodeValue::TaskItem(done) => units.push(ParagraphUnit::Text(TextSpan {
            text: if done.symbol.is_some() {
                "[x] "
            } else {
                "[ ] "
            }
            .to_string(),
            style: style.clone(),
        })),
        _ => {
            let mut next = style.clone();
            collect_inline_children(node, &mut next, units);
        }
    }
}

fn collect_rich_text<'a>(node: &'a AstNode<'a>) -> Vec<TextSpan> {
    let mut units = Vec::new();
    collect_inline_children(node, &mut TextStyle::default(), &mut units);
    text_units_only(units)
}

fn text_units_only(units: Vec<ParagraphUnit>) -> Vec<TextSpan> {
    units
        .into_iter()
        .map(|unit| match unit {
            ParagraphUnit::Text(span) => span,
            ParagraphUnit::Image { alt, .. } => TextSpan {
                text: if alt.is_empty() {
                    "[image]".to_string()
                } else {
                    format!("[image: {alt}]")
                },
                style: TextStyle {
                    italic: true,
                    ..TextStyle::default()
                },
            },
        })
        .collect()
}

fn normalize_spans(spans: Vec<TextSpan>) -> Vec<TextSpan> {
    if spans.is_empty() {
        return vec![TextSpan::plain(" ")];
    }
    spans
}

fn code_block_spans(literal: &str) -> Vec<TextSpan> {
    vec![TextSpan {
        text: literal.to_string(),
        style: TextStyle {
            code: true,
            ..TextStyle::default()
        },
    }]
}

fn plain_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut out = String::new();
    plain_text_into(node, &mut out);
    out
}

fn plain_text_into<'a>(node: &'a AstNode<'a>, out: &mut String) {
    match &node.data.borrow().value {
        NodeValue::Text(text) => out.push_str(text),
        NodeValue::Code(code) => out.push_str(&code.literal),
        NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
        NodeValue::Image(_) => {
            for child in node.children() {
                plain_text_into(child, out);
            }
        }
        _ => {
            for child in node.children() {
                plain_text_into(child, out);
            }
        }
    }
}

fn table_rows<'a>(node: &'a AstNode<'a>) -> Vec<Vec<Vec<TextSpan>>> {
    let mut rows = Vec::new();
    for row in node.children() {
        if !matches!(row.data.borrow().value, NodeValue::TableRow(_)) {
            continue;
        }
        let mut cells = Vec::new();
        for cell in row.children() {
            cells.push(collect_rich_text(cell));
        }
        rows.push(cells);
    }
    rows
}

fn measured_column_widths(rows: &[Vec<Vec<TextSpan>>], columns: usize, available: u32) -> Vec<u32> {
    let min_col = 72u32;
    let max_col = (available / columns as u32).max(min_col);
    let mut widths = vec![min_col; columns];
    for row in rows {
        for (idx, cell) in row.iter().enumerate().take(columns) {
            let text_len = cell
                .iter()
                .map(|span| span.text.chars().count())
                .sum::<usize>();
            let measured = (text_len as u32).saturating_mul(8).saturating_add(24);
            widths[idx] = widths[idx].max(measured.min(max_col));
        }
    }
    let total = widths.iter().sum::<u32>();
    if total > available {
        vec![(available / columns as u32).max(1); columns]
    } else {
        widths
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ImageSpec {
    url: String,
    alt: String,
    width_px: Option<u32>,
}

fn parse_markdown_image_spec(raw: &str) -> ImageSpec {
    let raw = raw.trim();
    let Some((url, meta)) = raw.rsplit_once('|') else {
        return ImageSpec {
            url: raw.to_string(),
            alt: String::new(),
            width_px: None,
        };
    };
    let Some(width_px) = parse_width_directive(meta) else {
        return ImageSpec {
            url: raw.to_string(),
            alt: String::new(),
            width_px: None,
        };
    };
    ImageSpec {
        url: url.trim().to_string(),
        alt: String::new(),
        width_px: Some(width_px),
    }
}

fn parse_width_directive(meta: &str) -> Option<u32> {
    meta.split_whitespace().find_map(|token| {
        let (name, value) = token.split_once('=')?;
        if name.eq_ignore_ascii_case("width") {
            parse_image_width(value)
        } else {
            None
        }
    })
}

fn parse_image_width(value: &str) -> Option<u32> {
    let value = value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_end_matches("px")
        .trim();
    value.parse::<u32>().ok().filter(|width| *width > 0)
}

fn is_html_comment(html: &str) -> bool {
    let trimmed = html.trim();
    trimmed.starts_with("<!--") && trimmed.ends_with("-->")
}

fn parse_html_image(html: &str) -> Option<ImageSpec> {
    let trimmed = html.trim();
    let content = trimmed.strip_prefix('<')?.trim_start();
    if content.len() < 3 || !content[..3].eq_ignore_ascii_case("img") {
        return None;
    }
    let rest = &content[3..];
    if rest
        .chars()
        .next()
        .is_some_and(|ch| !ch.is_whitespace() && ch != '/' && ch != '>')
    {
        return None;
    }
    let attrs = rest
        .trim()
        .trim_end_matches('>')
        .trim_end_matches('/')
        .trim();
    let attrs = parse_html_attributes(attrs);
    let url = attrs
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("src"))
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())?;
    let alt = attrs
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("alt"))
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let width_px = attrs
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("width"))
        .and_then(|(_, value)| parse_image_width(value));

    Some(ImageSpec { url, alt, width_px })
}

fn parse_html_attributes(input: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let mut i = 0usize;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = input[name_start..i].trim().to_ascii_lowercase();
        if name.is_empty() {
            break;
        }

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let value_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let value = input[value_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
                value
            } else {
                let value_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                input[value_start..i].trim().to_string()
            }
        } else {
            String::new()
        };
        attrs.push((name, value));
    }
    attrs
}

fn preprocess_markdown_image_width_syntax(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_fence: Option<char> = None;
    for segment in input.split_inclusive('\n') {
        let (line, newline) = segment
            .strip_suffix('\n')
            .map(|line| (line, "\n"))
            .unwrap_or((segment, ""));

        if let Some(marker) = markdown_fence_marker(line) {
            out.push_str(line);
            out.push_str(newline);
            if in_fence == Some(marker) {
                in_fence = None;
            } else if in_fence.is_none() {
                in_fence = Some(marker);
            }
            continue;
        }

        if in_fence.is_some() {
            out.push_str(line);
        } else {
            out.push_str(&rewrite_markdown_image_width_line(line));
        }
        out.push_str(newline);
    }
    if !input.ends_with('\n') && input.is_empty() {
        return String::new();
    }
    out
}

fn markdown_fence_marker(line: &str) -> Option<char> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

fn rewrite_markdown_image_width_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0usize;
    while let Some(relative_start) = line[cursor..].find("![") {
        let start = cursor + relative_start;
        out.push_str(&line[cursor..start]);

        let alt_start = start + 2;
        let Some(relative_alt_end) = line[alt_start..].find("](") else {
            out.push_str(&line[start..]);
            return out;
        };
        let alt_end = alt_start + relative_alt_end;
        let dest_start = alt_end + 2;
        let Some(relative_dest_end) = line[dest_start..].find(')') else {
            out.push_str(&line[start..]);
            return out;
        };
        let dest_end = dest_start + relative_dest_end;
        let destination = &line[dest_start..dest_end];

        if destination.trim_start().starts_with('<')
            || parse_markdown_image_spec(destination).width_px.is_none()
        {
            out.push_str(&line[start..=dest_end]);
        } else {
            out.push_str(&line[start..dest_start]);
            out.push('<');
            out.push_str(destination);
            out.push('>');
            out.push(')');
        }
        cursor = dest_end + 1;
    }
    out.push_str(&line[cursor..]);
    out
}

pub fn resolve_image_path(url: &str, base_dir: Option<&Path>) -> Result<PathBuf> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Err(anyhow!("remote images are not supported"));
    }
    let path_part = url.split(['#', '?']).next().unwrap_or(url);
    let path = Path::new(path_part);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(base_dir.unwrap_or_else(|| Path::new(".")).join(path))
    }
}

pub fn load_markdown_image(
    url: &str,
    base_dir: Option<&Path>,
    theme: ThemeMode,
) -> Result<RgbaImage> {
    if url.starts_with("data:image/") {
        return load_data_uri_image(url, theme);
    }
    let path = resolve_image_path(url, base_dir)?;
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        let svg = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read SVG image {}", path.display()))?;
        return rasterize_svg(&svg, RenderTheme::for_mode(theme).background);
    }
    Ok(image::open(&path)
        .with_context(|| format!("failed to open image {}", path.display()))?
        .to_rgba8())
}

fn load_data_uri_image(url: &str, theme: ThemeMode) -> Result<RgbaImage> {
    let (meta, data) = url
        .split_once(',')
        .ok_or_else(|| anyhow!("invalid data URI image"))?;
    if !meta.contains(";base64") {
        return Err(anyhow!("only base64 data URI images are supported"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .context("failed to decode data URI image")?;
    if meta.starts_with("data:image/svg+xml") {
        let svg = std::str::from_utf8(&bytes).context("SVG data URI is not UTF-8")?;
        return rasterize_svg(svg, RenderTheme::for_mode(theme).background);
    }
    Ok(image::load_from_memory(&bytes)
        .context("failed to decode data URI image")?
        .to_rgba8())
}

fn spacer(width: u32, height: u32, color: image::Rgba<u8>) -> RgbaImage {
    RgbaImage::from_pixel(width.max(1), height.max(1), color)
}

fn blocks_to_image(blocks: Vec<RgbaImage>, width: u32, background: image::Rgba<u8>) -> RgbaImage {
    let height = blocks
        .iter()
        .map(RgbaImage::height)
        .fold(0u32, u32::saturating_add)
        .max(1);
    let mut canvas = Canvas::new(width, height, background);
    let mut y = 0u32;
    for block in blocks {
        canvas.overlay(0, y as i32, &block);
        y = y.saturating_add(block.height());
    }
    canvas.into_image()
}

#[allow(dead_code)]
fn _link_url(link: &NodeLink) -> &str {
    &link.url
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::render::{
        image_renderer::RenderedImage,
        layout::{Sizes, Spacing},
    };

    fn layout(cols: u16) -> Layout {
        Layout {
            cols,
            cell_width_px: 15,
            cell_height_px: 38,
            mono_px: 30.0,
            prose_px: 28.5,
            sizes: Sizes::default(),
            spacing: Spacing::default(),
        }
    }

    fn opts() -> MarkdownRenderOptions {
        MarkdownRenderOptions {
            layout: layout(28),
            theme: ThemeMode::Dark,
            zoom: 2.0,
            transparent: false,
            fonts: FontSet::bundled(),
            max_block_height_px: MAX_MERGED_BLOCK_HEIGHT_PX,
        }
    }

    fn painted(blocks: &[Block]) -> Vec<&RgbaImage> {
        blocks
            .iter()
            .filter_map(|block| match block {
                Block::Painted(image) => Some(image),
                Block::Code(_) => None,
            })
            .collect()
    }

    fn ink_height(image: &RgbaImage) -> u32 {
        let rows: Vec<u32> = (0..image.height())
            .filter(|&y| (0..image.width()).any(|x| image.get_pixel(x, y)[3] > 0))
            .collect();
        rows.last().map_or(0, |last| last - rows[0] + 1)
    }

    #[test]
    fn a_code_fence_splits_output_into_painted_code_painted() {
        let blocks =
            render_markdown_document("para\n\n```rust\nfn x() {}\n```\n\npara", None, &opts())
                .unwrap();
        assert!(
            matches!(&blocks[..], [Block::Painted(_), Block::Code(code), Block::Painted(_)]
                if code.language.as_deref() == Some("rust") && code.text.contains("fn x()")),
            "{blocks:?}"
        );
    }

    #[test]
    fn painted_blocks_fill_whole_terminal_rows() {
        let options = MarkdownRenderOptions {
            layout: layout(80),
            transparent: true,
            ..opts()
        };
        let doc = "# Title\n\nSome *prose* with `code`.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n";
        let blocks = render_markdown_document(doc, None, &options).unwrap();
        assert!(!blocks.is_empty());
        for image in painted(&blocks) {
            assert_eq!(image.width(), 1200);
            assert_eq!(image.height() % 38, 0, "height {}", image.height());
        }
    }

    #[test]
    fn a_mermaid_fence_stays_a_painted_diagram() {
        let blocks =
            render_markdown_document("```mermaid\ngraph LR\n  A --> B\n```\n", None, &opts())
                .unwrap();
        assert!(matches!(&blocks[..], [Block::Painted(_)]), "{blocks:?}");
    }

    #[test]
    fn an_html_block_prints_as_code_without_a_language() {
        let blocks = render_markdown_document("<div>\nhi\n</div>\n", None, &opts()).unwrap();
        assert!(
            matches!(&blocks[..], [Block::Code(code)] if code.language.is_none()),
            "{blocks:?}"
        );
    }

    #[test]
    fn an_empty_document_prints_nothing() {
        assert!(render_markdown_document("", None, &opts()).unwrap().is_empty());
    }

    #[test]
    fn a_document_that_is_only_code_is_one_code_block() {
        let blocks = render_markdown_document("```\nx\n```\n", None, &opts()).unwrap();
        assert!(matches!(&blocks[..], [Block::Code(_)]), "{blocks:?}");
    }

    fn first_ink_x(image: &RgbaImage) -> u32 {
        (0..image.width())
            .find(|&x| (0..image.height()).any(|y| image.get_pixel(x, y)[3] > 0))
            .unwrap_or(u32::MAX)
    }

    fn transparent_opts() -> MarkdownRenderOptions {
        MarkdownRenderOptions {
            layout: layout(60),
            transparent: true,
            ..opts()
        }
    }

    fn only_code(blocks: &[Block]) -> &CodeBlock {
        let codes: Vec<&CodeBlock> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Code(code) => Some(code),
                Block::Painted(_) => None,
            })
            .collect();
        assert_eq!(codes.len(), 1, "{blocks:?}");
        codes[0]
    }

    #[test]
    fn a_nested_list_item_is_its_own_block_and_indented_further() {
        let blocks = render_markdown_blocks("- two\n  - nested\n", None, &transparent_opts()).unwrap();
        let images = painted(&blocks);
        assert_eq!(images.len(), 2, "{blocks:?}");
        assert!(first_ink_x(images[1]) > first_ink_x(images[0]));
    }

    #[test]
    fn consecutive_painted_blocks_merge_without_per_item_row_padding() {
        let blocks = render_markdown_document(
            "- one\n- two\n- three\n- four\n",
            None,
            &transparent_opts(),
        )
        .unwrap();
        let images = painted(&blocks);
        assert_eq!(images.len(), 1, "{blocks:?}");
        let height = images[0].height();
        assert_eq!(height % 38, 0, "height {height}");
        assert!(height <= 5 * 38, "expected merged bullets <= 5 rows, got {height}");
    }

    #[test]
    fn coalesce_splits_tall_runs_at_block_boundaries() {
        let mk = |h: u32| Block::Painted(RgbaImage::from_pixel(20, h, rgba(1, 2, 3, 255)));
        let split = coalesce_painted_blocks(
            vec![mk(40), mk(40), mk(40)],
            20,
            10,
            rgba(0, 0, 0, 0),
            100,
        );
        let imgs = painted(&split);
        assert_eq!(imgs.len(), 2, "{split:?}");
        assert_eq!(imgs[0].height(), 80);
        assert_eq!(imgs[1].height(), 40);

        let oversized = coalesce_painted_blocks(
            vec![mk(150)],
            20,
            10,
            rgba(0, 0, 0, 0),
            100,
        );
        let imgs = painted(&oversized);
        assert_eq!(imgs.len(), 1, "{oversized:?}");
        assert_eq!(imgs[0].height(), 150);
    }

    #[test]
    fn max_terminal_block_height_stays_within_viewport_and_ceiling() {
        assert_eq!(max_terminal_block_height_px(30, 38), 28 * 38);
        assert_eq!(max_terminal_block_height_px(2, 38), 38);
        assert_eq!(
            max_terminal_block_height_px(200, 38),
            MAX_MERGED_BLOCK_HEIGHT_PX
        );

        let options = MarkdownRenderOptions {
            max_block_height_px: 80,
            ..transparent_opts()
        };
        let blocks = render_markdown_document(
            "- one\n- two\n- three\n- four\n",
            None,
            &options,
        )
        .unwrap();
        let images = painted(&blocks);
        assert!(images.len() > 1, "expected small max_block_height_px to split blocks: {blocks:?}");
    }

    #[test]
    fn spacing_config_controls_margins_gaps_and_line_height() {
        let with_spacing = |spacing: Spacing| {
            let mut o = transparent_opts();
            o.layout.spacing = spacing;
            o
        };

        let tight_margin = render_markdown_blocks(
            "Hello",
            None,
            &with_spacing(Spacing {
                page_margin: 0.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        let wide_margin = render_markdown_blocks(
            "Hello",
            None,
            &with_spacing(Spacing {
                page_margin: 2.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        assert!(first_ink_x(painted(&wide_margin)[0]) > first_ink_x(painted(&tight_margin)[0]));

        let tight_para = render_markdown_blocks(
            "first\n\nsecond\n",
            None,
            &with_spacing(Spacing {
                paragraph_gap: 0.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        let wide_para = render_markdown_blocks(
            "first\n\nsecond\n",
            None,
            &with_spacing(Spacing {
                paragraph_gap: 2.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        let height_sum = |blocks: Vec<Block>| -> u32 {
            painted(&blocks).iter().map(|i| i.height()).sum()
        };
        assert!(height_sum(wide_para) > height_sum(tight_para));

        let tight_list = render_markdown_blocks(
            "- a\n- b\n",
            None,
            &with_spacing(Spacing {
                list_item_gap: 0.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        let wide_list = render_markdown_blocks(
            "- a\n- b\n",
            None,
            &with_spacing(Spacing {
                list_item_gap: 1.5,
                ..Spacing::default()
            }),
        )
        .unwrap();
        assert!(height_sum(wide_list) > height_sum(tight_list));

        let tight_indent = render_markdown_blocks(
            "- a\n  - b\n",
            None,
            &with_spacing(Spacing {
                list_indent: 0.5,
                ..Spacing::default()
            }),
        )
        .unwrap();
        let wide_indent = render_markdown_blocks(
            "- a\n  - b\n",
            None,
            &with_spacing(Spacing {
                list_indent: 4.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        assert!(first_ink_x(painted(&wide_indent)[1]) > first_ink_x(painted(&tight_indent)[1]));

        let wrapped = "one two three four five six seven eight nine ten eleven twelve";
        let tight_line = render_markdown_blocks(
            wrapped,
            None,
            &with_spacing(Spacing {
                line_height: 1.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        let wide_line = render_markdown_blocks(
            wrapped,
            None,
            &with_spacing(Spacing {
                line_height: 2.0,
                ..Spacing::default()
            }),
        )
        .unwrap();
        assert!(height_sum(wide_line) > height_sum(tight_line));
    }

    #[test]
    fn a_code_block_in_a_list_item_is_indented_code() {
        let doc = "1. Install:\n\n   ```sh\n   cargo install x\n   ```\n";
        let blocks = render_markdown_document(doc, None, &transparent_opts()).unwrap();
        let code = only_code(&blocks);
        assert!(code.text.contains("cargo install x"));
        assert!(code.indent_cols > 0, "{code:?}");
        assert_eq!(code.quote_depth, 0);
    }

    #[test]
    fn a_code_block_in_a_quote_carries_the_quote_depth() {
        let doc = "> text\n>\n> ```\n> x\n> ```\n";
        let blocks = render_markdown_document(doc, None, &transparent_opts()).unwrap();
        assert_eq!(only_code(&blocks).quote_depth, 1);
        assert!(matches!(blocks[0], Block::Painted(_)), "{blocks:?}");
    }

    #[test]
    fn a_list_item_that_starts_with_code_still_shows_its_marker() {
        let doc = "- ```\n  x\n  ```\n";
        let blocks = render_markdown_document(doc, None, &transparent_opts()).unwrap();
        assert!(matches!(&blocks[..], [Block::Painted(_), Block::Code(_)]), "{blocks:?}");
    }

    #[test]
    fn heading_text_is_taller_than_prose_text() {
        let options = MarkdownRenderOptions {
            transparent: true,
            ..opts()
        };
        let heading = render_markdown_document("# Hx", None, &options).unwrap();
        let prose = render_markdown_document("Hx", None, &options).unwrap();
        assert!(ink_height(painted(&heading)[0]) > ink_height(painted(&prose)[0]));
    }

    #[test]
    fn transparent_page_has_a_clear_background_behind_visible_text() {
        let options = MarkdownRenderOptions {
            transparent: true,
            ..opts()
        };
        let blocks = render_markdown_document("Hello", None, &options).unwrap();
        let image = painted(&blocks)[0];
        assert_eq!(image.get_pixel(0, 0)[3], 0);
        assert!(image.pixels().any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn renders_basic_markdown_to_image() {
        let blocks =
            render_markdown_document("# Title\n\nHello **world**.", None, &opts()).unwrap();
        let images = painted(&blocks);
        assert!(!images.is_empty());
        assert!(images[0].width() > 0);
        assert!(images[0].height() > 0);
    }

    #[test]
    fn comrak_options_enable_gfm_extensions() {
        let options = comrak_options();
        assert!(options.extension.table);
        assert!(options.extension.strikethrough);
        assert!(options.extension.autolink);
        assert!(options.extension.tasklist);
        assert!(options.extension.tagfilter);
        assert!(!options.extension.footnotes);
        assert!(!options.extension.math_dollars);
        assert!(!options.extension.wikilinks_title_after_pipe);
        assert!(!options.extension.alerts);
    }

    #[test]
    fn code_block_spans_ignore_info_string() {
        let spans = code_block_spans("echo hello\n");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "echo hello\n");
        assert!(spans[0].style.code);
        assert!(!spans[0].text.contains("bash"));
    }

    #[test]
    fn inline_html_comments_are_ignored() {
        let arena = Arena::new();
        let root = parse_document(&arena, "A <!-- hidden --> B", &comrak_options());
        let paragraph = root.first_child().unwrap();
        let text = collect_rich_text(paragraph)
            .into_iter()
            .map(|span| span.text)
            .collect::<String>();
        assert_eq!(text, "A  B");
        assert!(!text.contains("hidden"));
    }

    #[test]
    fn block_html_comments_are_ignored() {
        let blocks = render_markdown_blocks("<!-- hidden -->\n\nvisible", None, &opts()).unwrap();
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn parses_markdown_image_width_spec() {
        let spec = parse_markdown_image_spec("images/a.png | width=100");
        assert_eq!(spec.url, "images/a.png");
        assert_eq!(spec.width_px, Some(100));
    }

    #[test]
    fn parses_html_image_tag_with_width() {
        let spec = parse_html_image("<img src=images/a.png alt=\"A\" width='100' />").unwrap();
        assert_eq!(spec.url, "images/a.png");
        assert_eq!(spec.alt, "A");
        assert_eq!(spec.width_px, Some(100));
    }

    #[test]
    fn collects_markdown_image_width_from_inline_image() {
        let arena = Arena::new();
        let input = preprocess_markdown_image_width_syntax("![](images/a.png | width=100)");
        let root = parse_document(&arena, &input, &comrak_options());
        let paragraph = root.first_child().unwrap();
        let mut units = Vec::new();
        collect_inline_children(paragraph, &mut TextStyle::default(), &mut units);
        assert_eq!(
            units,
            vec![ParagraphUnit::Image {
                url: "images/a.png".to_string(),
                alt: String::new(),
                width_px: Some(100),
            }]
        );
    }

    #[test]
    fn markdown_image_width_preprocess_skips_code_fences() {
        let input = "```bash\n![](images/a.png | width=100)\n```\n![](images/a.png | width=100)";
        let rewritten = preprocess_markdown_image_width_syntax(input);
        assert!(rewritten.contains("```bash\n![](images/a.png | width=100)\n```"));
        assert!(rewritten.ends_with("![](<images/a.png | width=100>)"));
    }

    #[test]
    fn parses_small_big_and_strike_as_inline_styles() {
        let arena = Arena::new();
        let root = parse_document(
            &arena,
            "A <small>tiny</small> <big>large</big> ~~gone~~",
            &comrak_options(),
        );
        let paragraph = root.first_child().unwrap();
        let spans = collect_rich_text(paragraph);
        assert!(
            spans
                .iter()
                .any(|span| span.text == "tiny" && span.style.scale < 1.0)
        );
        assert!(
            spans
                .iter()
                .any(|span| span.text == "large" && span.style.scale > 1.0)
        );
        assert!(
            spans
                .iter()
                .any(|span| span.text == "gone" && span.style.strike)
        );
    }

    #[test]
    fn table_renders_with_pixels() {
        let blocks =
            render_markdown_document("| A | B |\n|---|---|\n| c | d |\n", None, &opts()).unwrap();
        let rgba = painted(&blocks)[0];
        let bg = RenderTheme::for_mode(ThemeMode::Dark).background;
        assert!(rgba.pixels().any(|pixel| *pixel != bg));
    }

    #[test]
    fn resolves_relative_image_path() {
        let path = resolve_image_path("assets/a.png", Some(Path::new("/tmp/doc"))).unwrap();
        assert_eq!(path, Path::new("/tmp/doc/assets/a.png"));
    }

    #[test]
    fn rejects_remote_image_path() {
        assert!(resolve_image_path("http://example.com/a.png", None).is_err());
        assert!(resolve_image_path("https://example.com/a.png", None).is_err());
    }

    #[test]
    fn image_block_applies_explicit_width() {
        let dir =
            std::env::temp_dir().join(format!("viewmd_image_width_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.png");
        let img = RgbaImage::from_pixel(2, 4, rgba(4, 5, 6, 255));
        img.save(&file).unwrap();

        let options = opts();
        let theme = RenderTheme::for_mode(options.theme);
        let mut renderer = MarkdownRenderer::new(options, theme, Some(dir.clone()));
        // 100 px on the 2040 px reference page is 21 px on this 420 px page.
        let block = renderer.image_block("one.png", "", Some(100));
        assert_eq!(block.width(), 420);
        assert_eq!(block.height(), 42 + 14);

        let _ = fs::remove_file(file);
        let _ = fs::remove_dir(dir);
    }

    #[test]
    fn loads_base64_data_uri_image() {
        let img = RgbaImage::from_pixel(1, 1, rgba(1, 2, 3, 255));
        let rendered = RenderedImage::from_rgba(&img).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&rendered.png);
        let uri = format!("data:image/png;base64,{b64}");
        let loaded = load_markdown_image(&uri, None, ThemeMode::Dark).unwrap();
        assert_eq!(loaded.dimensions(), (1, 1));
    }

    #[test]
    fn loads_local_image() {
        let dir = std::env::temp_dir().join(format!("viewmd_image_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.png");
        let img = RgbaImage::from_pixel(2, 3, rgba(4, 5, 6, 255));
        img.save(&file).unwrap();
        let loaded = load_markdown_image("one.png", Some(&dir), ThemeMode::Dark).unwrap();
        assert_eq!(loaded.dimensions(), (2, 3));
        let _ = fs::remove_file(file);
        let _ = fs::remove_dir(dir);
    }
}
