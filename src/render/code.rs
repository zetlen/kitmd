//! Code blocks printed as terminal text between painted images, so they use
//! the terminal's own font and can be selected and copied.

use std::io::{self, Write};

use once_cell::sync::Lazy;
use syntect::{
    easy::HighlightLines,
    highlighting::{Theme, ThemeSet},
    parsing::SyntaxSet,
};

const FALLBACK_SYNTAX_THEME: &str = "base16-ocean.dark";
const TAB_STOP: usize = 4;
const RESET: &str = "\x1b[0m";

static SYNTAXES: Lazy<SyntaxSet> = Lazy::new(SyntaxSet::load_defaults_newlines);
static THEMES: Lazy<ThemeSet> = Lazy::new(ThemeSet::load_defaults);

#[derive(Debug, Clone, PartialEq)]
pub struct CodeBlock {
    pub language: Option<String>,
    pub text: String,
    pub indent_cols: u16,
    pub quote_depth: u8,
}

#[derive(Debug, Clone)]
pub struct CodeStyle {
    pub left_pad_cols: u16,
    pub syntax_theme: String,
    pub bar_color: (u8, u8, u8),
}

pub fn write_code_block<W: Write>(out: &mut W, block: &CodeBlock, style: &CodeStyle) -> io::Result<()> {
    let prefix = row_prefix(block, style);
    let text = sanitize(&block.text);
    let text = text.strip_suffix('\n').unwrap_or(&text);

    writeln!(out, "{prefix}{RESET}")?;
    let syntax = block
        .language
        .as_deref()
        .and_then(|language| SYNTAXES.find_syntax_by_token(language));
    match syntax {
        Some(syntax) => {
            let mut highlighter = HighlightLines::new(syntax, theme(&style.syntax_theme));
            for line in text.split('\n') {
                write!(out, "{prefix}")?;
                // The newline-aware syntax set needs each line to end in a newline.
                let line = format!("{line}\n");
                let regions = highlighter
                    .highlight_line(&line, &SYNTAXES)
                    .map_err(io::Error::other)?;
                for (region_style, piece) in regions {
                    let piece = piece.trim_end_matches('\n');
                    if piece.is_empty() {
                        continue;
                    }
                    let c = region_style.foreground;
                    write!(out, "\x1b[38;2;{};{};{}m{piece}", c.r, c.g, c.b)?;
                }
                writeln!(out, "{RESET}")?;
            }
        }
        None => {
            for line in text.split('\n') {
                writeln!(out, "{prefix}{line}{RESET}")?;
            }
        }
    }
    // ponytail: a line wider than the page is soft-wrapped by the terminal, so its
    // continuation loses the indent and quote bars; cut or re-indent if that bothers.
    writeln!(out, "{prefix}{RESET}")?;
    Ok(())
}

fn theme(name: &str) -> &'static Theme {
    THEMES
        .themes
        .get(name)
        .unwrap_or_else(|| &THEMES.themes[FALLBACK_SYNTAX_THEME])
}

fn row_prefix(block: &CodeBlock, style: &CodeStyle) -> String {
    let (r, g, b) = style.bar_color;
    let mut prefix = " ".repeat(usize::from(style.left_pad_cols));
    for _ in 0..block.quote_depth {
        prefix.push_str(&format!("\x1b[38;2;{r};{g};{b}m\u{258E}{RESET} "));
    }
    prefix.push_str(&" ".repeat(usize::from(block.indent_cols)));
    prefix
}

/// A document is untrusted input: a control character copied to the terminal
/// could move the cursor, rename the window, or write the clipboard.
fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                out.push('\n');
                column = 0;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\t' => {
                let spaces = TAB_STOP - column % TAB_STOP;
                out.push_str(&" ".repeat(spaces));
                column += spaces;
            }
            c if c.is_control() => {
                out.push('\u{FFFD}');
                column += 1;
            }
            c => {
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(language: Option<&str>, text: &str) -> CodeBlock {
        CodeBlock {
            language: language.map(str::to_string),
            text: text.to_string(),
            indent_cols: 0,
            quote_depth: 0,
        }
    }

    fn style(left_pad_cols: u16) -> CodeStyle {
        CodeStyle {
            left_pad_cols,
            syntax_theme: "base16-ocean.dark".to_string(),
            bar_color: (104, 118, 135),
        }
    }

    fn written(block: &CodeBlock, style: &CodeStyle) -> String {
        let mut out = Vec::new();
        write_code_block(&mut out, block, style).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn rust_code_gets_truecolor_foreground_and_no_background() {
        let s = written(&block(Some("rust"), "fn main() {}\n"), &style(0));
        assert!(s.contains("\x1b[38;2;"));
        assert!(!s.contains("\x1b[48;"));
    }

    #[test]
    fn every_row_ends_with_an_attribute_reset() {
        let s = written(&block(Some("rust"), "fn a() {}\nlet b = 1;\n"), &style(2));
        assert!(s.lines().all(|line| line.ends_with("\x1b[0m")), "{s:?}");
    }

    #[test]
    fn unknown_language_prints_plain_text_between_empty_rows() {
        let s = written(&block(Some("nope"), "hello\n"), &style(0));
        assert_eq!(s, "\x1b[0m\nhello\x1b[0m\n\x1b[0m\n");
    }

    #[test]
    fn each_enclosing_quote_prints_one_bar() {
        let mut b = block(None, "x\n");
        b.quote_depth = 2;
        let s = written(&b, &style(0));
        let code_row = s.lines().nth(1).unwrap();
        assert_eq!(code_row.matches('▎').count(), 2);
        assert!(code_row.contains("\x1b[38;2;104;118;135m▎"));
    }

    #[test]
    fn page_margin_and_list_indent_come_before_the_code() {
        let mut b = block(None, "hello\n");
        b.indent_cols = 3;
        let s = written(&b, &style(2));
        assert!(s.contains("\n     hello\x1b[0m\n"), "{s:?}");
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        for language in [None, Some("rust")] {
            let s = written(&block(language, "a\x1b[2Jb\x07c\u{9b}d\n"), &style(0));
            assert!(!s.contains("\x1b[2J"), "{s:?}");
            assert!(!s.contains('\x07') && !s.contains('\u{9b}'), "{s:?}");
            assert!(s.contains('\u{FFFD}'), "{s:?}");
        }
    }

    #[test]
    fn tabs_expand_to_four_column_stops_and_carriage_returns_are_dropped() {
        let s = written(&block(None, "\tx\r\nab\ty\r\n"), &style(0));
        assert!(s.contains("\n    x\x1b[0m\n"), "{s:?}");
        assert!(s.contains("\nab  y\x1b[0m\n"), "{s:?}");
        assert!(!s.contains('\r'));
    }

    #[test]
    fn unknown_syntax_theme_falls_back_instead_of_failing() {
        let mut st = style(0);
        st.syntax_theme = "no such theme".to_string();
        assert!(written(&block(Some("rust"), "fn a() {}\n"), &st).contains("\x1b[38;2;"));
    }
}
