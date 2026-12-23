//! Asking the terminal whether it is currently dark or light.
//!
//! `CSI ? 996 n` is answered by `CSI ? 997 ; 1 n` (dark) or `CSI ? 997 ; 2 n` (light); see
//! <https://contour-terminal.org/vt-extensions/color-palette-update-notifications/>.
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

/// The scheme query, then a DA1 request.
///
/// Practically every terminal answers DA1, so its reply says "no scheme report is coming" without
/// waiting out the timeout.  The order matters twice over: a reply that arrives after we stop
/// listening reaches crossterm, and there DA1's final `c` ends the sequence the `997` report
/// would otherwise leave its parser stuck in.
#[cfg(unix)]
const QUERY: &[u8] = b"\x1b[?996n\x1b[c";

/// Longest wait for the replies.
#[cfg(unix)]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Cap on the bytes read, so a stream of input that never contains a reply can't hold us.
#[cfg(unix)]
const MAX_REPLY: usize = 4096;

/// Ask the terminal for its color scheme; `None` when it doesn't report one.
///
/// Reads the reply off stdin, so raw mode must be on and nothing else may be reading: call it
/// before the event reader starts or while that is paused.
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
    stdout.write_all(QUERY).ok()?;
    stdout.flush().ok()?;

    let fd = stdin.as_raw_fd();
    let deadline = Instant::now() + TIMEOUT;
    let mut reply = Vec::new();
    while reply.len() < MAX_REPLY {
        let left = deadline.saturating_duration_since(Instant::now());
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
            return parsed.scheme;
        }
    }
    tracing::debug!("no DA1 reply to the color scheme query");
    parse_reply(&reply).scheme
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
    scheme: Option<ColorScheme>,
    /// The DA1 reply has arrived, so nothing more is coming.
    complete: bool,
}

/// Pick the two replies out of `bytes`, which may also hold typed-ahead keys or a sequence cut
/// short.
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_reply(bytes: &[u8]) -> Reply {
    const CSI_PRIVATE: &[u8] = b"\x1b[?";
    let mut reply = Reply::default();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(scheme: Option<ColorScheme>, complete: bool) -> Reply {
        Reply { scheme, complete }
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
}
