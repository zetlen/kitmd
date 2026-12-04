use std::io::Write;

use anyhow::Result;
use base64::Engine;

use crate::render::image_renderer::RenderedImage;

const KITTY_CHUNK_BYTES: usize = 4096;

/// Sends the image at its own pixel size. Callers paint it to fill whole cells,
/// so the terminal never scales it.
pub fn print_image<W: Write>(writer: &mut W, image: RenderedImage) -> Result<()> {
    let encoded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&image.png);
    let mut chunks = encoded.as_bytes().chunks(KITTY_CHUNK_BYTES).peekable();
    let mut first = true;

    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(writer, "\x1b_Ga=T,f=100,t=d,q=2,m={more};")?;
            first = false;
        } else {
            write!(writer, "\x1b_Gq=2,m={more};")?;
        }
        writer.write_all(chunk)?;
        write!(writer, "\x1b\\")?;
    }

    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use image::RgbaImage;

    use super::*;
    use crate::render::image_renderer::{RenderedImage, rgba};

    #[test]
    fn emits_kitty_png_escape_sequence() {
        let img = RgbaImage::from_pixel(4, 4, rgba(255, 0, 0, 255));
        let rendered = RenderedImage::from_rgba(&img).unwrap();
        let mut out = Vec::new();
        print_image(&mut out, rendered).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("\u{1b}_Ga=T"));
        assert!(text.contains("q=2"));
        assert!(text.contains("f=100"));
        // The image is painted at its placed size; the terminal must not scale it.
        assert!(!text.contains(",c=") && !text.contains(",r="));
    }

    #[test]
    fn every_chunk_suppresses_terminal_responses() {
        let rendered = RenderedImage {
            png: vec![7; 10_000],
        };
        let mut out = Vec::new();
        print_image(&mut out, rendered).unwrap();
        let text = String::from_utf8_lossy(&out);
        let chunks: Vec<&str> = text.split("\u{1b}_G").skip(1).collect();
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.contains("q=2")));
    }
}
