//! Collapsible `<details>` sections (issue #106): recognizing the HTML that opens and closes
//! one, and the session's open / closed choices.
//!
//! pulldown-cmark knows nothing of `<details>`: it ends an HTML block at a blank line, so
//!
//! ```text
//! <details>
//! <summary>More</summary>
//!
//! Body *Markdown*.
//!
//! </details>
//! ```
//!
//! arrives as three top-level blocks, an HTML block, a paragraph and another HTML block.
//! [`group_details`](super::parser::group_details) pairs the tags, using the recognizers here,
//! and turns them into [`Block::DetailsOpen`](super::Block::DetailsOpen) and
//! [`Block::DetailsClose`](super::Block::DetailsClose); the body stays the top-level blocks
//! between them.  The compact form, with no blank line between the tags, is one HTML block whose
//! body GitHub shows as HTML rather than Markdown; it stays a raw
//! [`Block::Html`](super::Block::Html), as does an opener that is never closed and any section
//! inside a list, quote or footnote.  See `docs/dev/details.md`.

use std::collections::BTreeMap;

/// A section's identity: its index among the document's `<details>` sections in document
/// (pre-order) order, nested ones and those inside collapsed bodies included.  The index into
/// `ParsedDoc::details`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DetailsId(pub u32);

/// The open / closed state a parse resolves each section to: the user's choice where there is
/// one, the section's `open` attribute otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetailsState {
    /// Every section expanded, whatever was chosen: the diff review, which must never hide a
    /// change behind a fold.
    pub expand_all: bool,
    /// The user's choices, `true` = expanded.  Absolute rather than "toggled from the default",
    /// so adding or removing `open` in the source never flips what the user picked.
    pub overrides: BTreeMap<DetailsId, bool>,
}

impl DetailsState {
    /// Every section expanded (see [`expand_all`](Self::expand_all)).
    pub fn all_expanded() -> Self {
        Self {
            expand_all: true,
            ..Self::default()
        }
    }

    /// Whether section `id`, whose opener has the `open` attribute when `open_attr`, is
    /// expanded.
    pub fn expanded(&self, id: DetailsId, open_attr: bool) -> bool {
        self.expand_all || self.overrides.get(&id).copied().unwrap_or(open_attr)
    }
}

/// What an opening HTML block says about its section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opener {
    /// The `open` attribute is present.
    pub open: bool,
    /// The `<summary>` text, when the opener's block holds one.
    pub summary: Option<String>,
}

/// The most `<details>` sections one nests in, counting itself.  A deeper one stays raw HTML:
/// every fold level costs the reader a click and indents the body two more cells.
pub const MAX_DETAILS_DEPTH: usize = 5;

/// Where a top-level block sits among the `<details>` sections around it, as
/// [`resolve_details`](super::parser::resolve_details) settles it: what the renderer indents it by
/// and whether it shows at all.  1:1 with the top-level blocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Fold {
    /// The sections enclosing the block.  A section's own tag lines count the sections around
    /// it, not itself, so its disclosure row and end marker sit one level out from its body.
    pub depth: u8,
    /// Inside a collapsed section (its `</details>` line included): the block renders no rows.
    pub hidden: bool,
}

impl Fold {
    /// Cells the section indent puts before each of the block's rows.
    pub fn inset(self) -> usize {
        usize::from(self.depth) * SECTION_INDENT
    }
}

/// Cells a section's body is indented by: the width of its `▸ ` marker.
pub const SECTION_INDENT: usize = 2;

/// The longest summary kept, in chars: it renders on one row, and the document is untrusted.
const SUMMARY_MAX_CHARS: usize = 512;

/// The opener of a section, when `html` (a [`Block::Html`](super::Block::Html) body) is
/// `<details …>` followed by nothing but whitespace and at most one `<summary>…</summary>`.
/// Anything else after the tag (the compact form's body) leaves the block raw.
pub fn parse_opener(html: &str) -> Option<Opener> {
    let rest = strip_tag_name(html.trim_start(), "details")?;
    let (attrs, rest) = split_at_tag_end(rest)?;
    let open = attr_names(attrs).any(|name| name.eq_ignore_ascii_case("open"));
    let rest = rest.trim_start();
    let summary = if rest.is_empty() {
        None
    } else {
        Some(parse_summary_only(rest)?)
    };
    Some(Opener { open, summary })
}

/// The summary text, when `html` is nothing but one `<summary>…</summary>` element: the block a
/// blank line between `<details>` and `<summary>` makes of it.
pub fn parse_summary_only(html: &str) -> Option<String> {
    let rest = strip_tag_name(html.trim_start(), "summary")?;
    let (_, rest) = split_at_tag_end(rest)?;
    let close = find_ascii_ci(rest, "</summary")?;
    let inner = &rest[..close];
    let after = strip_tag_name(&rest[close..], "/summary")?;
    let (_, after) = split_at_tag_end(after)?;
    after.trim().is_empty().then(|| summary_text(inner))
}

/// Whether `html`'s first line is a `</details>` closing tag, alone on it.  Lines after it
/// (a comment directly under it, #107) are split off by the grouping pass.
pub fn is_closer(html: &str) -> bool {
    let first = html.lines().next().unwrap_or("").trim();
    strip_tag_name(first, "/details")
        .and_then(split_at_tag_end)
        .is_some_and(|(attrs, rest)| attrs.trim().is_empty() && rest.trim().is_empty())
}

/// What a section with summary `summary` shows on its disclosure row: the summary, or
/// "Details" for none, as a browser shows it.
pub fn summary_label(summary: &str) -> &str {
    if summary.is_empty() {
        "Details"
    } else {
        summary
    }
}

// ── Scanning ──────────────────────────────────────────────────────────────

/// `s` past `<name`, when it opens with that tag (ASCII case-insensitively) and the name ends
/// there: followed by whitespace, `>` or `/`.
fn strip_tag_name<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let rest = s.strip_prefix('<')?;
    let head = rest.get(..name.len())?;
    if !head.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = &rest[name.len()..];
    match rest.chars().next() {
        Some(c) if c.is_ascii_whitespace() || c == '>' || c == '/' => Some(rest),
        _ => None,
    }
}

/// Split a tag's remainder at its closing `>`, outside quoted attribute values: the attribute
/// text before it, the text after it.  `None` for a tag never closed.
fn split_at_tag_end(s: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => {
                let attrs = s[..i].strip_suffix('/').unwrap_or(&s[..i]);
                return Some((attrs, &s[i + 1..]));
            }
            _ => {}
        }
    }
    None
}

/// The attribute names in a tag's attribute text, skipping values.
fn attr_names(attrs: &str) -> impl Iterator<Item = &str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = &attrs[start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            match bytes.get(i) {
                Some(&q @ (b'"' | b'\'')) => {
                    i += 1;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    i = (i + 1).min(bytes.len());
                }
                _ => {
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                }
            }
        }
        Some(name)
    })
}

/// The byte index of `needle` (ASCII) in `haystack`, ASCII case-insensitively.
fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

/// A summary element's content as the one line of plain text the disclosure row shows: tags
/// dropped, the common entities decoded, whitespace runs collapsed, control characters (which
/// could drive the terminal) removed, and the length capped.
fn summary_text(inner: &str) -> String {
    let mut text = String::with_capacity(inner.len());
    let mut rest = inner;
    while let Some(lt) = rest.find('<') {
        text.push_str(&rest[..lt]);
        let after_lt = &rest[lt + 1..];
        // As a browser's tokenizer reads it, a `<` opens a tag only before a letter, `/`, `!`
        // or `?`; otherwise it is text (`a < b`).
        if !after_lt.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
        {
            text.push('<');
            rest = after_lt;
            continue;
        }
        // A tag never closed swallows the rest, as a browser's tokenizer does.
        rest = split_at_tag_end(after_lt).map_or("", |(_, after)| after);
    }
    text.push_str(rest);
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(SUMMARY_MAX_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opener_without_summary() {
        assert_eq!(
            parse_opener("<details>\n"),
            Some(Opener {
                open: false,
                summary: None
            })
        );
    }

    #[test]
    fn opener_with_summary_and_open_attribute() {
        let o = parse_opener("<DETAILS class=\"x\" open>\n<summary>Click <b>me</b></summary>\n")
            .unwrap();
        assert!(o.open);
        assert_eq!(o.summary.as_deref(), Some("Click me"));
    }

    #[test]
    fn open_inside_a_quoted_value_is_not_the_attribute() {
        let o = parse_opener("<details title=\"open\">\n").unwrap();
        assert!(!o.open);
        assert!(parse_opener("<details open=\"open\">").unwrap().open);
        assert!(parse_opener("<details open=\"\">").unwrap().open);
    }

    #[test]
    fn compact_form_is_not_an_opener() {
        assert_eq!(
            parse_opener("<details><summary>X</summary>\nbody\n</details>\n"),
            None
        );
        assert_eq!(parse_opener("<details>body"), None);
    }

    #[test]
    fn other_tags_are_not_openers() {
        assert_eq!(parse_opener("<detailsx>"), None);
        assert_eq!(parse_opener("<div>"), None);
        assert_eq!(parse_opener("<details"), None);
    }

    #[test]
    fn standalone_summary() {
        assert_eq!(
            parse_summary_only("<summary>\n  A &amp; B\n</summary>\n").as_deref(),
            Some("A & B")
        );
        assert_eq!(parse_summary_only("<summary>A</summary> tail"), None);
        assert_eq!(parse_summary_only("<summary>A"), None);
    }

    #[test]
    fn a_quoted_gt_does_not_end_a_summary_tag() {
        assert_eq!(
            parse_summary_only("<summary><b title=\"a>b\">bold</b> text</summary>").as_deref(),
            Some("bold text")
        );
    }

    #[test]
    fn a_lt_not_opening_a_tag_is_summary_text() {
        assert_eq!(
            parse_summary_only("<summary>a < b, 1 <2 and <b>c</b></summary>").as_deref(),
            Some("a < b, 1 <2 and c")
        );
        assert_eq!(
            parse_summary_only("<summary>x <!-- note --> y</summary>").as_deref(),
            Some("x y")
        );
    }

    #[test]
    fn summary_strips_control_characters() {
        assert_eq!(
            parse_summary_only("<summary>a\u{1b}[31mb</summary>").as_deref(),
            Some("a [31mb")
        );
    }

    #[test]
    fn closer_is_the_first_line() {
        assert!(is_closer("</details>\n"));
        assert!(is_closer("  </DETAILS >\n<!-- c -->\n"));
        assert!(!is_closer("</details> text\n"));
        assert!(!is_closer("</detailsx>\n"));
        assert!(!is_closer("<details>\n"));
    }

    #[test]
    fn state_prefers_the_override_then_the_attribute() {
        let mut s = DetailsState::default();
        assert!(!s.expanded(DetailsId(0), false));
        assert!(s.expanded(DetailsId(0), true));
        s.overrides.insert(DetailsId(0), false);
        assert!(!s.expanded(DetailsId(0), true));
        assert!(DetailsState::all_expanded().expanded(DetailsId(0), false));
    }
}
