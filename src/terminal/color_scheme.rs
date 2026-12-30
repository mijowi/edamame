//! Asking the terminal whether it is currently dark or light.
//!
//! `CSI ? 996 n` is answered by `CSI ? 997 ; 1 n` (dark) or `CSI ? 997 ; 2 n` (light); see
//! <https://contour-terminal.org/vt-extensions/color-palette-update-notifications/>.
//!
//! Far fewer terminals answer that than report their background color (`OSC 11 ; ?`), so the same
//! write asks for both, and a terminal that reports no scheme is classified by the luminance of its
//! background instead.  A reported scheme wins: it is the terminal's own statement, where the
//! background is a guess that a theme with an unusual background can defeat.
//!
//! crossterm 0.29 has no OSC parser: an OSC 11 reply that reached it would arrive as `Alt-]`
//! followed by its text as typed keys.  So `query` reads up to its own DA1, after every reply it
//! asked for, flushes stale input first so an earlier probe's DA1 can't end the read early, and
//! waits longer once the terminal has started answering.
//!
//! The protocol's other half, live notifications (`CSI ? 2031 h`), must **not** be enabled while
//! the crate is on crossterm 0.29: its parser has no arm for an unsolicited `997` report and
//! swallows all input after one, until a `c` or `u` arrives.

/// The color scheme a terminal reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    Dark,
    Light,
}

/// The scheme query, the background color query, then a DA1 request.
///
/// Practically every terminal answers DA1, and terminals answer in order, so its reply says "no
/// other reply is coming" without waiting out the timeout.  Last matters twice over: a reply that
/// arrives after we stop listening reaches crossterm, and there DA1's final `c` ends the sequence
/// the `997` report would otherwise leave its parser stuck in.  The OSC query ends with BEL, the
/// terminator that most terminals accept; replies use either BEL or ST.
#[cfg(unix)]
const QUERY: &[u8] = b"\x1b[?996n\x1b]11;?\x07\x1b[c";

/// Longest wait for the replies from a terminal that hasn't started answering.
#[cfg(unix)]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Added to [`TIMEOUT`] once a reply has started to arrive: the rest are on the way, and an OSC 11
/// reply that arrived after the read would reach crossterm as typed keys.  A terminal that answers
/// nothing within [`TIMEOUT`] but replies later can still leak one; that is not worth a longer
/// startup for every terminal that never answers.
#[cfg(unix)]
const GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// Cap on the bytes read, so a stream of input that never contains a reply can't hold us.
#[cfg(unix)]
const MAX_REPLY: usize = 4096;

/// Ask the terminal for its color scheme, falling back to its background color; `None` when it
/// reports neither.
///
/// Reads the reply off stdin, so raw mode must be on and nothing else may be reading: call it
/// before the event reader starts or while that is paused.  Discards input already queued on the
/// tty, typed-ahead keys included.
#[cfg(unix)]
pub fn query() -> Option<ColorScheme> {
    use std::io::{IsTerminal, Write};
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    if !stdin.is_terminal() || !stdout.is_terminal() {
        return None;
    }
    let fd = stdin.as_raw_fd();
    // A DA1 reply left unread by an earlier probe would otherwise end the read below before this
    // query's replies arrive, and send those — the OSC 11 reply among them — on to crossterm.
    // SAFETY: `fd` is stdin, checked to be a terminal above; TCIFLUSH only drops queued input.
    unsafe {
        libc::tcflush(fd, libc::TCIFLUSH);
    }
    stdout.write_all(QUERY).ok()?;
    stdout.flush().ok()?;

    let start = Instant::now();
    let mut reply = Vec::new();
    while reply.len() < MAX_REPLY {
        let limit = if answering(&reply) {
            TIMEOUT + GRACE
        } else {
            TIMEOUT
        };
        let left = limit.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // Rounded up, so a sub-millisecond remainder can't become a busy loop of zero waits.
        let wait_ms = left.as_millis() as libc::c_int + 1;
        // SAFETY: `poll_fd` is one valid, initialized `pollfd`, matching the count of 1.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, wait_ms) };
        if ready < 0 && interrupted() {
            continue;
        }
        if ready <= 0 {
            break;
        }
        let mut chunk = [0u8; 256];
        // SAFETY: `chunk` is writable for exactly the length passed.
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n < 0 && interrupted() {
            continue;
        }
        // An error or end of input; `try_from` rejects the negative case.
        let Some(n) = usize::try_from(n).ok().filter(|n| *n > 0) else {
            break;
        };
        reply.extend_from_slice(&chunk[..n]);
        let parsed = parse_reply(&reply);
        if parsed.complete {
            return parsed.resolved();
        }
    }
    tracing::debug!("no DA1 reply to the color scheme query");
    parse_reply(&reply).resolved()
}

/// No terminal on Windows reports a scheme through the console API crossterm reads.
#[cfg(not(unix))]
pub fn query() -> Option<ColorScheme> {
    None
}

#[cfg(unix)]
fn interrupted() -> bool {
    std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Default, PartialEq, Eq)]
struct Reply {
    /// From the `997` report.
    scheme: Option<ColorScheme>,
    /// From the OSC 11 background color.
    background: Option<ColorScheme>,
    /// The DA1 reply has arrived, so nothing more is coming.
    complete: bool,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl Reply {
    fn resolved(&self) -> Option<ColorScheme> {
        if self.scheme.is_none() && self.background.is_some() {
            tracing::debug!("no color scheme reported; classified the background color instead");
        }
        self.scheme.or(self.background)
    }
}

/// Whether `bytes` holds the start of a reply to the query: a private CSI or an OSC 11.  Typed keys
/// don't count, so typing during the wait doesn't extend it.
#[cfg_attr(not(unix), allow(dead_code))]
fn answering(bytes: &[u8]) -> bool {
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    has(b"\x1b[?") || has(b"\x1b]11;")
}

/// Pick the three replies out of `bytes`, which may also hold typed-ahead keys or a sequence cut
/// short.
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_reply(bytes: &[u8]) -> Reply {
    const CSI_PRIVATE: &[u8] = b"\x1b[?";
    let mut reply = Reply {
        background: parse_background(bytes),
        ..Reply::default()
    };
    let mut rest = bytes;
    while let Some(start) = rest
        .windows(CSI_PRIVATE.len())
        .position(|w| w == CSI_PRIVATE)
    {
        rest = &rest[start + CSI_PRIVATE.len()..];
        let Some(end) = rest
            .iter()
            .position(|b| !(b.is_ascii_digit() || *b == b';'))
        else {
            break;
        };
        match (&rest[..end], rest[end]) {
            (b"997;1", b'n') => reply.scheme = Some(ColorScheme::Dark),
            (b"997;2", b'n') => reply.scheme = Some(ColorScheme::Light),
            (_, b'c') => {
                reply.complete = true;
                break;
            }
            _ => {}
        }
        // Not past the terminator: in a malformed sequence it may be the next one's ESC.
        rest = &rest[end..];
    }
    reply
}

/// Classify the background color in an `OSC 11 ; rgb:R/G/B` reply, ended by BEL or ST; `None`
/// when there is no complete, well-formed one.  `rgba:R/G/B/A` is accepted too, its alpha ignored.
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_background(bytes: &[u8]) -> Option<ColorScheme> {
    const OSC_11: &[u8] = b"\x1b]11;";
    let start = bytes.windows(OSC_11.len()).position(|w| w == OSC_11)? + OSC_11.len();
    let body = &bytes[start..];
    // Either terminator: BEL, or ST's leading ESC.  No terminator means the reply is cut short.
    let body = &body[..body.iter().position(|b| matches!(b, b'\x07' | b'\x1b'))?];
    let body = std::str::from_utf8(body).ok()?;
    let (space, channels) = body.split_once(':')?;
    let want = match space {
        "rgb" => 3,
        "rgba" => 4,
        _ => return None,
    };
    let channels: Vec<f64> = channels.split('/').map(channel).collect::<Option<_>>()?;
    if channels.len() != want {
        return None;
    }
    Some(classify(channels[0], channels[1], channels[2]))
}

/// One X11 color channel: 1 to 4 hex digits, scaled to `0.0..=1.0` by its own width.
fn channel(hex: &str) -> Option<f64> {
    if !(1..=4).contains(&hex.len()) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let max = (1u32 << (4 * hex.len())) - 1;
    Some(f64::from(u32::from_str_radix(hex, 16).ok()?) / f64::from(max))
}

/// Light when black text on the background contrasts more than white text would, by the WCAG
/// relative luminance and contrast ratio.  The two ratios are equal at a luminance of about 0.18:
/// mid-gray to the eye, well below the 0.5 a naive midpoint would put there.
fn classify(r: f64, g: f64, b: f64) -> ColorScheme {
    fn linear(c: f64) -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    let against_black = (luminance + 0.05) / 0.05;
    let against_white = 1.05 / (luminance + 0.05);
    if against_black > against_white {
        ColorScheme::Light
    } else {
        ColorScheme::Dark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(scheme: Option<ColorScheme>, complete: bool) -> Reply {
        Reply {
            scheme,
            background: None,
            complete,
        }
    }

    fn background(bytes: &str) -> Option<ColorScheme> {
        parse_background(bytes.as_bytes())
    }

    #[test]
    fn reads_the_reported_scheme() {
        assert_eq!(
            parse_reply(b"\x1b[?997;1n\x1b[?62;22c"),
            reply(Some(ColorScheme::Dark), true)
        );
        assert_eq!(
            parse_reply(b"\x1b[?997;2n\x1b[?62;22c"),
            reply(Some(ColorScheme::Light), true)
        );
    }

    #[test]
    fn a_terminal_that_only_answers_da1_reports_nothing() {
        assert_eq!(parse_reply(b"\x1b[?1;2c"), reply(None, true));
    }

    #[test]
    fn unknown_values_are_ignored() {
        for bytes in [
            b"\x1b[?997;3n\x1b[?1c".as_slice(),
            b"\x1b[?997n\x1b[?1c",
            b"\x1b[?997;1;2n\x1b[?1c",
            b"\x1b[?996;1n\x1b[?1c",
        ] {
            assert_eq!(parse_reply(bytes), reply(None, true), "{bytes:?}");
        }
    }

    /// Replies arrive in arbitrary pieces; no prefix may claim more than it holds.
    #[test]
    fn a_partial_reply_is_incomplete() {
        let full = b"\x1b[?997;2n\x1b[?62c";
        let scheme_len = b"\x1b[?997;2n".len();
        for len in 0..full.len() {
            let want = (len >= scheme_len).then_some(ColorScheme::Light);
            assert_eq!(parse_reply(&full[..len]), reply(want, false), "{len}");
        }
    }

    #[test]
    fn typed_ahead_keys_and_garbage_are_skipped() {
        assert_eq!(
            parse_reply(b"hc\x1b[A\x1b[?99\x1b[?997;1nx\xff\x1b[?6c"),
            reply(Some(ColorScheme::Dark), true)
        );
    }

    #[test]
    fn reads_the_background_color() {
        assert_eq!(
            background("\x1b]11;rgb:1e1e/1e1e/2e2e\x07"),
            Some(ColorScheme::Dark)
        );
        assert_eq!(
            background("\x1b]11;rgb:fafa/f9f9/f8f8\x1b\\"),
            Some(ColorScheme::Light)
        );
    }

    #[test]
    fn channels_of_any_width_scale_to_their_own_maximum() {
        for bytes in [
            "\x1b]11;rgb:f/f/f\x07",
            "\x1b]11;rgb:ff/ff/ff\x07",
            "\x1b]11;rgb:fff/fff/fff\x07",
            "\x1b]11;rgb:ffff/ffff/ffff\x07",
        ] {
            assert_eq!(background(bytes), Some(ColorScheme::Light), "{bytes:?}");
        }
        assert_eq!(
            background("\x1b]11;rgb:0/00/000\x07"),
            Some(ColorScheme::Dark)
        );
    }

    #[test]
    fn rgba_is_read_and_its_alpha_ignored() {
        assert_eq!(
            background("\x1b]11;rgba:ffff/ffff/ffff/0000\x07"),
            Some(ColorScheme::Light)
        );
    }

    /// Mid-gray to the eye (sRGB ~0x76, luminance ~0.18) is the boundary, not 0x80.
    #[test]
    fn the_boundary_is_perceptual_mid_gray() {
        assert_eq!(
            background("\x1b]11;rgb:70/70/70\x07"),
            Some(ColorScheme::Dark)
        );
        assert_eq!(
            background("\x1b]11;rgb:7c/7c/7c\x07"),
            Some(ColorScheme::Light)
        );
        // Green carries most of the luminance, blue little.
        assert_eq!(
            background("\x1b]11;rgb:00/b0/00\x07"),
            Some(ColorScheme::Light)
        );
        assert_eq!(
            background("\x1b]11;rgb:00/00/ff\x07"),
            Some(ColorScheme::Dark)
        );
    }

    #[test]
    fn a_malformed_or_unterminated_background_is_ignored() {
        for bytes in [
            "\x1b]11;rgb:ffff/ffff/ffff",
            "\x1b]11;rgb:ffff/ffff\x07",
            "\x1b]11;rgb:ffff/ffff/ffff/ffff\x07",
            "\x1b]11;rgba:ffff/ffff/ffff\x07",
            "\x1b]11;rgb:fffff/0/0\x07",
            "\x1b]11;rgb:/0/0\x07",
            "\x1b]11;rgb:g/0/0\x07",
            "\x1b]11;#ffffff\x07",
            "\x1b]10;rgb:ffff/ffff/ffff\x07",
        ] {
            assert_eq!(background(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn a_reported_scheme_wins_over_the_background() {
        let parsed = parse_reply(b"\x1b[?997;1n\x1b]11;rgb:ffff/ffff/ffff\x07\x1b[?62c");
        assert_eq!(parsed.scheme, Some(ColorScheme::Dark));
        assert_eq!(parsed.background, Some(ColorScheme::Light));
        assert!(parsed.complete);
        assert_eq!(parsed.resolved(), Some(ColorScheme::Dark));
    }

    #[test]
    fn without_a_scheme_the_background_decides() {
        let parsed = parse_reply(b"\x1b]11;rgb:f9f9/f9f9/f9f9\x1b\\\x1b[?62;22c");
        assert_eq!(parsed.scheme, None);
        assert!(parsed.complete);
        assert_eq!(parsed.resolved(), Some(ColorScheme::Light));
    }

    #[test]
    fn typed_keys_around_the_background_are_skipped() {
        let parsed = parse_reply(b"ab\x1b[A\x1b]11;rgb:ffff/ffff/ffff\x07cd\x1b[?1c");
        assert_eq!(parsed.resolved(), Some(ColorScheme::Light));
        assert!(parsed.complete);
    }

    /// An `Alt` key typed mid-reply sends an ESC, which reads as an early ST; nothing is guessed.
    #[test]
    fn a_background_cut_short_by_a_typed_escape_is_ignored() {
        assert_eq!(background("\x1b]11;rgb:ffff/ff\x1bxff/ffff\x07"), None);
    }

    #[test]
    fn only_a_reply_counts_as_answering() {
        assert!(!answering(b""));
        assert!(!answering(b"abc\x1b[A\x1bx\x1b]"));
        assert!(answering(b"x\x1b[?997"));
        assert!(answering(b"\x1b]11;rgb:ff"));
    }
}
