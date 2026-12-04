use std::time::Duration;

use crate::render::image_renderer::ThemeMode;

const DEFAULT_CELL_WIDTH_PX: u32 = 10;
const DEFAULT_CELL_HEIGHT_PX: u32 = 20;
const CSI_CELL_SIZE_TIMEOUT: Duration = Duration::from_millis(50);

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) struct TerminalGeometry {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) cell_width_px: u32,
    pub(crate) cell_height_px: u32,
}

impl TerminalGeometry {
    pub(crate) fn current() -> Self {
        let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
        Self::current_with_reported_cells(cols, rows)
    }

    pub(crate) fn current_with_reported_cells(cols: u16, rows: u16) -> Self {
        let mut cols = cols.max(1);
        let mut rows = rows.max(1);

        if let Some(winsize) = ioctl_winsize() {
            cols = winsize.cols.max(1);
            rows = winsize.rows.max(1);
            if let Some((cell_width_px, cell_height_px)) = winsize.cell_size() {
                return Self::with_cell_size(cols, rows, cell_width_px, cell_height_px);
            }
        }

        if let Some((cell_width_px, cell_height_px)) = query_cell_size_with_csi() {
            return Self::with_cell_size(cols, rows, cell_width_px, cell_height_px);
        }

        Self::from_cells(cols, rows)
    }

    pub(crate) fn from_cells(cols: u16, rows: u16) -> Self {
        Self::with_cell_size(cols, rows, DEFAULT_CELL_WIDTH_PX, DEFAULT_CELL_HEIGHT_PX)
    }

    pub(crate) fn with_cell_size(
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
            cell_width_px: cell_width_px.max(1),
            cell_height_px: cell_height_px.max(1),
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct RawWinsize {
    cols: u16,
    rows: u16,
    xpixel: u32,
    ypixel: u32,
}

impl RawWinsize {
    fn cell_size(self) -> Option<(u32, u32)> {
        let cols = u32::from(self.cols);
        let rows = u32::from(self.rows);
        if cols == 0 || rows == 0 {
            return None;
        }

        if self.xpixel >= 2 * cols && self.ypixel >= 4 * rows {
            Some(((self.xpixel / cols).max(1), (self.ypixel / rows).max(1)))
        } else {
            None
        }
    }
}

#[cfg(unix)]
fn ioctl_winsize() -> Option<RawWinsize> {
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
        if unsafe { libc::isatty(fd) } != 1 {
            continue;
        }

        let mut winsize = std::mem::MaybeUninit::<libc::winsize>::zeroed();
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, winsize.as_mut_ptr()) } != 0 {
            continue;
        }

        let winsize = unsafe { winsize.assume_init() };
        if winsize.ws_col == 0 || winsize.ws_row == 0 {
            continue;
        }

        return Some(RawWinsize {
            cols: winsize.ws_col,
            rows: winsize.ws_row,
            xpixel: u32::from(winsize.ws_xpixel),
            ypixel: u32::from(winsize.ws_ypixel),
        });
    }

    None
}

#[cfg(not(unix))]
fn ioctl_winsize() -> Option<RawWinsize> {
    None
}

#[cfg(unix)]
fn query_cell_size_with_csi() -> Option<(u32, u32)> {
    query_tty(b"\x1b[16t", parse_csi_16t_response)
}

/// The terminal's background colour, from an `OSC 11` query. `None` when there
/// is no terminal or it does not answer within the timeout.
#[cfg(unix)]
pub(crate) fn query_background_rgb() -> Option<(u8, u8, u8)> {
    query_tty(b"\x1b]11;?\x1b\\", parse_osc11_response)
}

#[cfg(not(unix))]
pub(crate) fn query_background_rgb() -> Option<(u8, u8, u8)> {
    None
}

/// Dark text palette for dark backgrounds, by sRGB relative luminance.
pub(crate) fn palette_for((r, g, b): (u8, u8, u8)) -> ThemeMode {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    if luminance < 0.5 {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

/// Writes `request` to the controlling terminal in raw mode and reads until
/// `parse` recognises a reply or the timeout passes.
#[cfg(unix)]
fn query_tty<T>(request: &[u8], parse: fn(&[u8]) -> Option<T>) -> Option<T> {
    use std::fs::OpenOptions;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    struct TermiosRestore {
        fd: libc::c_int,
        original: libc::termios,
    }

    impl Drop for TermiosRestore {
        fn drop(&mut self) {
            let _ = unsafe { libc::tcsetattr(self.fd, libc::TCSAFLUSH, &self.original) };
        }
    }

    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let fd = tty.as_raw_fd();

    let mut original = std::mem::MaybeUninit::<libc::termios>::zeroed();
    if unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) } != 0 {
        return None;
    }
    let original = unsafe { original.assume_init() };

    let mut raw = original;
    raw.c_iflag = 0;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO);
    raw.c_cc[libc::VMIN] = 0;
    raw.c_cc[libc::VTIME] = 0;

    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return None;
    }
    let _restore = TermiosRestore { fd, original };

    tty.write_all(request).ok()?;
    tty.flush().ok()?;

    let deadline = Instant::now() + CSI_CELL_SIZE_TIMEOUT;
    let mut response = Vec::with_capacity(128);
    let mut buf = [0_u8; 128];

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready <= 0 {
            break;
        }

        match tty.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                response.extend_from_slice(&buf[..n]);
                if let Some(value) = parse(&response) {
                    return Some(value);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }

    parse(&response)
}

fn parse_osc11_response(data: &[u8]) -> Option<(u8, u8, u8)> {
    const PREFIX: &str = "\x1b]11;rgb:";
    let text = String::from_utf8_lossy(data);
    let start = text.find(PREFIX)? + PREFIX.len();
    let rest = &text[start..];
    let end = rest.find(['\x07', '\x1b'])?;
    let mut channels = rest[..end].split('/').map(|hex| {
        // Keep the high byte of 16-bit channels; 8-bit channels are used as is.
        let high = hex.get(..2.min(hex.len()))?;
        u8::from_str_radix(high, 16).ok()
    });
    Some((channels.next()??, channels.next()??, channels.next()??))
}

#[cfg(not(unix))]
fn query_cell_size_with_csi() -> Option<(u32, u32)> {
    None
}

fn parse_csi_16t_response(data: &[u8]) -> Option<(u32, u32)> {
    const PREFIX: &str = "\x1b[6;";

    let text = std::str::from_utf8(data).ok()?;
    for (start, _) in text.match_indices(PREFIX) {
        let rest = &text[start + PREFIX.len()..];
        let end = rest.find('t')?;
        let mut parts = rest[..end].split(';');
        let height = parts.next()?.parse::<u32>().ok()?;
        let width = parts.next()?.parse::<u32>().ok()?;
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_background_colour_reply_ended_by_bel_or_st() {
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:1414/1818/1c1c\x07"),
            Some((0x14, 0x18, 0x1c))
        );
        assert_eq!(
            parse_osc11_response(b"noise\x1b]11;rgb:ff/ff/ff\x1b\\"),
            Some((255, 255, 255))
        );
        assert_eq!(parse_osc11_response(b"\x1b]11;rgb:zz/00/00\x07"), None);
    }

    #[test]
    fn dark_backgrounds_pick_the_dark_palette_and_light_ones_the_light() {
        assert_eq!(palette_for((0x14, 0x18, 0x1c)), ThemeMode::Dark);
        assert_eq!(palette_for((250, 250, 248)), ThemeMode::Light);
        assert_eq!(palette_for((0x80, 0x80, 0x80)), ThemeMode::Dark);
    }

    #[test]
    fn parses_csi_16t_cell_size_response() {
        assert_eq!(parse_csi_16t_response(b"noise\x1b[6;19;9t"), Some((9, 19)));
    }

    #[test]
    fn rejects_implausible_ioctl_pixel_sizes() {
        let winsize = RawWinsize {
            cols: 80,
            rows: 24,
            xpixel: 80,
            ypixel: 24,
        };

        assert_eq!(winsize.cell_size(), None);
    }
}
