use std::time::Duration;

use crate::render::image_renderer::ThemeMode;

const DEFAULT_CELL_WIDTH_PX: u32 = 10;
const DEFAULT_CELL_HEIGHT_PX: u32 = 20;
/// Upper bound on waiting for a terminal reply. The wait normally ends much
/// sooner, when the reply to the device-attributes query arrives.
const QUERY_TIMEOUT: Duration = Duration::from_secs(1);
/// Every terminal answers this, in order, so its reply marks the end of all
/// replies to the queries sent before it.
const DEVICE_ATTRIBUTES_QUERY: &[u8] = b"\x1b[c";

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
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    query_on(&mut tty, request, parse, QUERY_TIMEOUT)
}

#[cfg(unix)]
fn query_on<T>(
    tty: &mut std::fs::File,
    request: &[u8],
    parse: fn(&[u8]) -> Option<T>,
    timeout: Duration,
) -> Option<T> {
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

    let fd = tty.as_raw_fd();

    let mut original = std::mem::MaybeUninit::<libc::termios>::zeroed();
    if unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) } != 0 {
        return None;
    }
    let original = unsafe { original.assume_init() };

    // Reads time out after 0.1 s instead of waiting in poll(): macOS poll() does
    // not support /dev/tty and returns at once, which ended the wait before the
    // reply arrived and let the reply reach the shell as typed input.
    let mut raw = original;
    raw.c_iflag = 0;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO);
    raw.c_cc[libc::VMIN] = 0;
    raw.c_cc[libc::VTIME] = 1;

    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return None;
    }
    let _restore = TermiosRestore { fd, original };

    tty.write_all(request).ok()?;
    tty.write_all(DEVICE_ATTRIBUTES_QUERY).ok()?;
    tty.flush().ok()?;

    let deadline = Instant::now() + timeout;
    let mut response = Vec::with_capacity(128);
    let mut buf = [0_u8; 128];
    while Instant::now() < deadline && !has_device_attributes_reply(&response) {
        match tty.read(&mut buf) {
            Ok(n) => response.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }

    parse(&response)
}

/// A primary device attributes reply: `ESC [ ?` then digits and `;`, then `c`.
fn has_device_attributes_reply(data: &[u8]) -> bool {
    data.windows(3)
        .enumerate()
        .filter(|(_, window)| *window == b"\x1b[?")
        .any(|(start, _)| {
            data[start + 3..]
                .iter()
                .find(|byte| !(byte.is_ascii_digit() || **byte == b';'))
                == Some(&b'c')
        })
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

    /// A pseudo-terminal whose other end answers like a terminal does: it reads
    /// the whole request, then replies to each query in order.
    #[cfg(unix)]
    fn answering_pty(reply: &'static [u8], expect: &'static [u8]) -> (std::fs::File, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::os::fd::FromRawFd;
        let (mut master, mut slave) = (0, 0);
        let rc = unsafe {
            libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        assert_eq!(rc, 0, "openpty failed");
        let mut master = unsafe { std::fs::File::from_raw_fd(master) };
        let slave = unsafe { std::fs::File::from_raw_fd(slave) };
        let terminal = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut buf = [0u8; 64];
            while !seen.windows(expect.len()).any(|w| w == expect) {
                let n = master.read(&mut buf).unwrap();
                assert!(n > 0, "pty closed before the request arrived");
                seen.extend_from_slice(&buf[..n]);
            }
            master.write_all(reply).unwrap();
            // Keep the terminal end open until the reader is done with it.
            let _ = master.read(&mut buf);
        });
        (slave, terminal)
    }

    #[cfg(unix)]
    fn pending_input_bytes(file: &std::fs::File) -> libc::c_int {
        use std::os::fd::AsRawFd;
        let mut pending: libc::c_int = 0;
        unsafe { libc::ioctl(file.as_raw_fd(), libc::FIONREAD, &mut pending) };
        pending
    }

    #[test]
    fn recognises_a_device_attributes_reply() {
        assert!(has_device_attributes_reply(b"\x1b]11;rgb:1/2/3\x07\x1b[?62;22c"));
        assert!(has_device_attributes_reply(b"\x1b[?6c"));
        assert!(!has_device_attributes_reply(b"\x1b[?62;22"));
        assert!(!has_device_attributes_reply(b"\x1b]11;rgb:1/2/3\x07"));
    }

    #[cfg(unix)]
    #[test]
    fn a_terminal_without_background_queries_answers_only_attributes_and_nothing_leaks() {
        let (mut tty, terminal) = answering_pty(b"\x1b[?62;22c", b"\x1b[c");
        let rgb = query_on(
            &mut tty,
            b"\x1b]11;?\x1b\\",
            parse_osc11_response,
            Duration::from_secs(2),
        );
        assert_eq!(rgb, None);
        assert_eq!(pending_input_bytes(&tty), 0, "reply bytes left for the shell");
        drop(tty);
        terminal.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_background_reply_is_read_in_full_and_none_is_left_for_the_shell() {
        let (mut tty, terminal) = answering_pty(
            b"\x1b]11;rgb:1212/1212/1212\x1b\\\x1b[?62;22c",
            b"\x1b]11;?\x1b\\",
        );
        let rgb = query_on(
            &mut tty,
            b"\x1b]11;?\x1b\\",
            parse_osc11_response,
            Duration::from_secs(2),
        );
        assert_eq!(rgb, Some((0x12, 0x12, 0x12)));
        assert_eq!(pending_input_bytes(&tty), 0, "reply bytes left for the shell");
        drop(tty);
        terminal.join().unwrap();
    }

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
