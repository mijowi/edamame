//! Shared helpers used across the renderer's block / inline pipelines.
//! Free functions only — none of these depend on `Renderer`.

use std::borrow::Cow;

use percent_encoding::percent_decode_str;
use ratatui::style::Style;
use ratatui::text::Span;

use crate::config::Theme;
use crate::image::local_path::{classify, Reference};
use crate::markdown::table_layout::{self, char_cells};

/// Padding runs up to this many cells borrow from a static string instead of allocating.  Past
/// it (a terminal wider than this) they fall back to an owned `String`, as before.
const STATIC_PAD_CELLS: usize = 512;

const SPACES: &str = {
    const BYTES: [u8; STATIC_PAD_CELLS] = [b' '; STATIC_PAD_CELLS];
    match std::str::from_utf8(&BYTES) {
        Ok(s) => s,
        Err(_) => panic!("ASCII spaces are UTF-8"),
    }
};

const NBSPS: &str = {
    const BYTES: [u8; STATIC_PAD_CELLS * 2] = {
        // U+00A0 is `C2 A0` in UTF-8.
        let mut bytes = [0u8; STATIC_PAD_CELLS * 2];
        let mut i = 0;
        while i < STATIC_PAD_CELLS {
            bytes[2 * i] = 0xC2;
            bytes[2 * i + 1] = 0xA0;
            i += 1;
        }
        bytes
    };
    match std::str::from_utf8(&BYTES) {
        Ok(s) => s,
        Err(_) => panic!("NBSP pairs are UTF-8"),
    }
};

/// `n` spaces, borrowed from a static string when it is long enough.
///
/// Padding is most of the spans a table or code block renders, and a render-cache hit clones
/// every span of every cached row on each reparse: a borrowed span clones without allocating,
/// so this takes those spans out of the per-edit allocation count entirely.
pub(crate) fn spaces(n: usize) -> Cow<'static, str> {
    match SPACES.get(..n) {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(" ".repeat(n)),
    }
}

/// `n` no-break spaces (U+00A0), borrowed like [`spaces`].
pub(super) fn nbsps(n: usize) -> Cow<'static, str> {
    match NBSPS.get(..2 * n) {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned("\u{00A0}".repeat(n)),
    }
}

/// One character tagged with its source span's style, so the table renderer's
/// inline-aware wrap keeps styling across a cell's row breaks.
#[derive(Debug, Clone, Copy)]
pub(super) struct StyledChar {
    pub(super) ch: char,
    pub(super) style: Style,
}

/// Terminal columns a styled run occupies — the unit every table-cell width decision uses, so a
/// CJK glyph costs two.
pub(super) fn styled_cells(chars: &[StyledChar]) -> usize {
    chars.iter().map(|c| char_cells(c.ch)).sum()
}

/// Wrap styled chars into rows of width ≤ `width` cells through [`table_layout::wrap_ranges`],
/// keeping each char's style.  Returns at least one (possibly empty) row.
pub(super) fn wrap_styled_chars(chars: &[StyledChar], width: usize) -> Vec<Vec<StyledChar>> {
    let plain: Vec<char> = chars.iter().map(|c| c.ch).collect();
    table_layout::wrap_ranges(&plain, width)
        .into_iter()
        .map(|r| chars[r].to_vec())
        .collect()
}

/// Append a `StyledChar` slice as `Span`s, coalescing same-style runs.
pub(super) fn extend_with_styled_chars(out: &mut Vec<Span<'static>>, chars: &[StyledChar]) {
    if chars.is_empty() {
        return;
    }
    let mut current_style = chars[0].style;
    let mut buf = String::new();
    for c in chars {
        if c.style != current_style {
            if !buf.is_empty() {
                out.push(Span::styled(std::mem::take(&mut buf), current_style));
            }
            current_style = c.style;
        }
        buf.push(c.ch);
    }
    if !buf.is_empty() {
        out.push(Span::styled(buf, current_style));
    }
}

/// Truncate `text` to at most `width` character cells.  The table renderer's
/// single-line path uses this rather than overflow the trailing border when an
/// inline-formatted cell exceeds its column allocation.  A wide glyph that would
/// straddle the limit is dropped rather than half-drawn.
pub(super) fn truncate_to_width(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cw = char_cells(ch);
        if used + cw > width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

/// Display text for a link/image with empty bracket content: the file name for a local path,
/// with its `#fragment` kept, both percent-decoded (`my%20notes.md#intro` → `my notes.md#intro`),
/// else the destination as written.  The path is read by [`classify`], as following the link
/// would read it.
pub(crate) fn link_fallback(url: &str) -> String {
    link_fallback_chars(url)
        .into_iter()
        .map(|(c, _)| c)
        .collect()
}

/// [`link_fallback`]'s chars, each with the byte offset in `url` of the source it shows; a
/// decoded char sits on its first `%XX` escape.  How a fallback maps back onto its destination.
pub(crate) fn link_fallback_chars(url: &str) -> Vec<(char, usize)> {
    let as_written = |s: &str, base: usize| -> Vec<(char, usize)> {
        s.char_indices().map(|(at, c)| (c, base + at)).collect()
    };
    let Reference::Local { path, fragment } = classify(url) else {
        return as_written(url, 0);
    };
    let Some(name) = path.file_name() else {
        return as_written(url, 0);
    };
    let name = name.to_string_lossy();
    // Any `file:` prefix included: the name is the path's last component either way.
    let raw_path = &url[..url.find(['?', '#']).unwrap_or(url.len())];
    // `classify` leaves a path whose escapes aren't UTF-8 undecoded.
    let path_chars = if percent_decode_str(raw_path).decode_utf8().is_ok() {
        decode_with_offsets(raw_path, 0)
    } else {
        as_written(raw_path, 0)
    };
    let decoded: String = path_chars.iter().map(|&(c, _)| c).collect();
    let Some(at) = decoded.rfind(name.as_ref()) else {
        return as_written(url, 0);
    };
    let skip = decoded[..at].chars().count();
    let mut out = path_chars[skip..skip + name.chars().count()].to_vec();
    if let (Some(fragment), Some(hash)) = (fragment, url.find('#')) {
        out.push(('#', hash));
        out.extend(decode_with_offsets(fragment, hash + 1));
    }
    out
}

/// `raw` percent-decoded, lossily as `decode_utf8_lossy` does, each char with the byte offset
/// (plus `base`) in `raw` of the source it came from.
fn decode_with_offsets(raw: &str, base: usize) -> Vec<(char, usize)> {
    let src = raw.as_bytes();
    let hex = |i: usize| src.get(i).and_then(|&b| char::from(b).to_digit(16));
    let mut bytes = Vec::with_capacity(src.len());
    let mut from = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        from.push(base + i);
        match (src[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                bytes.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (b, ..) => {
                bytes.push(b);
                i += 1;
            }
        }
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut pos = 0;
    for chunk in bytes.utf8_chunks() {
        out.extend(
            chunk
                .valid()
                .char_indices()
                .map(|(k, c)| (c, from[pos + k])),
        );
        pos += chunk.valid().len();
        if !chunk.invalid().is_empty() {
            out.push((char::REPLACEMENT_CHARACTER, from[pos]));
            pos += chunk.invalid().len();
        }
    }
    out
}

/// Link style by what following the link does, read by [`classify`]: a jump within the document
/// → `link_heading`, a file on this machine (`file:` URLs included) → `link_file`, anything else
/// → `link_text`.
pub(super) fn link_style_for(url: &str, theme: &Theme) -> Style {
    match classify(url) {
        Reference::ThisDocument { .. } => theme.link_heading,
        Reference::Local { .. } => theme.link_file,
        Reference::Url | Reference::OtherHost => theme.link_text,
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Style};

    use super::*;

    fn styled(s: &str, style: Style) -> Vec<StyledChar> {
        s.chars().map(|ch| StyledChar { ch, style }).collect()
    }

    fn text_of(row: &[StyledChar]) -> String {
        row.iter().map(|c| c.ch).collect()
    }

    #[test]
    fn padding_borrows_up_to_the_static_run_and_allocates_past_it() {
        for n in [0, 1, 7, STATIC_PAD_CELLS] {
            assert_eq!(spaces(n), " ".repeat(n));
            assert!(matches!(spaces(n), Cow::Borrowed(_)));
            assert_eq!(nbsps(n), "\u{00A0}".repeat(n));
            assert!(matches!(nbsps(n), Cow::Borrowed(_)));
        }
        let past = STATIC_PAD_CELLS + 3;
        assert_eq!(spaces(past), " ".repeat(past));
        assert_eq!(nbsps(past), "\u{00A0}".repeat(past));
    }

    #[test]
    fn truncate_to_width_drops_a_wide_glyph_straddling_the_limit() {
        assert_eq!(truncate_to_width("日本語", 5), "日本");
        assert_eq!(truncate_to_width("日本語", 1), "");
        assert_eq!(truncate_to_width("ab日", 3), "ab");
    }

    #[test]
    fn wrap_styled_chars_breaks_cjk_between_glyphs_and_keeps_styles() {
        let bold = Style::default().fg(Color::Red);
        let mut chars = styled("ab ", Style::default());
        chars.extend(styled("日本語", bold));
        let rows = wrap_styled_chars(&chars, 5);
        let texts: Vec<String> = rows.iter().map(|r| text_of(r)).collect();
        assert_eq!(texts, vec!["ab 日", "本語"]);
        assert!(rows[1].iter().all(|c| c.style == bold));
        assert!(rows.iter().all(|r| styled_cells(r) <= 5));
    }

    #[test]
    fn wrap_styled_chars_returns_one_empty_row_for_empty_input() {
        assert_eq!(wrap_styled_chars(&[], 5).len(), 1);
    }

    #[test]
    fn link_fallback_shows_the_decoded_file_name() {
        assert_eq!(link_fallback("docs/my%20notes.md"), "my notes.md");
        assert_eq!(link_fallback("a.md?v=2#intro"), "a.md#intro");
        assert_eq!(link_fallback("a.md#%E6%97%A5"), "a.md#日");
        for url in ["https://example.com/a", "#top", "//host/x.md", "?v=2"] {
            assert_eq!(link_fallback(url), url, "{url}");
        }
    }

    #[test]
    fn link_fallback_chars_sit_on_their_source() {
        let at = |url| {
            link_fallback_chars(url)
                .into_iter()
                .map(|(_, at)| at)
                .collect::<Vec<_>>()
        };
        // `d/a%20b.md?v#%E6%97%A5x`: the space on its `%`, `日` on its first escape.
        assert_eq!(
            at("d/a%20b.md?v#%E6%97%A5x"),
            [2, 3, 6, 7, 8, 9, 12, 13, 22]
        );
        assert_eq!(at("a%FF.md"), [0, 1, 2, 3, 4, 5, 6], "left undecoded");
        assert_eq!(at("x#%FFy"), [0, 1, 2, 5], "one U+FFFD for the bad escape");
        assert_eq!(at("https://e/a"), (0..11).collect::<Vec<_>>());
    }

    #[test]
    fn links_are_styled_by_what_following_them_does() {
        let theme = Theme::default();
        for (url, style) in [
            ("C:/x.md", theme.link_file),
            ("file:///x.md", theme.link_file),
            ("#top", theme.link_heading),
            ("?v=2#top", theme.link_heading),
            ("https://x", theme.link_text),
            ("//host/x.md", theme.link_text),
        ] {
            assert_eq!(link_style_for(url, &theme), style, "{url}");
        }
    }
}
