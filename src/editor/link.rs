//! Link target classification for link following (see `docs/dev/link-following.md`).
//! Deliberately pure — no I/O, no `App` state — so mouse and keyboard dispatch share it.

use std::path::{Path, PathBuf};

use crate::image::local_path::{classify, resolve_against, Reference};

/// A classified link destination ready for App-level dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// Absolute URL with a scheme (`https:`, `mailto:`, …); opened by the OS handler.
    Url(String),
    /// Local path, resolved against the document's directory when relative.  `.md` opens
    /// in-editor, anything else goes to `open::that`.  `fragment` is the `#section` of a
    /// deep link, split off before resolution — left attached it reached the OS handler as
    /// `editing.md#heading` and failed (issue #38).  `None` for no or an empty fragment.
    LocalFile {
        path: PathBuf,
        fragment: Option<String>,
    },
    /// A path or `file:` URL naming another machine (`//host/x`, `file://host/x`), refused with
    /// a notice: on Windows opening it, even checking it exists, offers the server the user's
    /// credentials ([`Reference::OtherHost`]).
    OtherHost(String),
    /// In-document `#heading` anchor; `"#"` yields `Anchor("")` and the caller decides.  A
    /// destination with no path (`?v=2#intro`) is one too, as in a browser.
    Anchor(String),
    /// Footnote reference `[^label]` (raw label); built by the footnote scanner, not `parse`.
    Footnote(String),
    /// A footnote definition's back-link to the reference the reader came from.
    FootnoteBack(String),
}

impl LinkTarget {
    /// Classify `url`, resolving relative local paths against `base_dir`.  A local path is read
    /// as the image loader and the HTML export read it ([`classify`]): `file:` URLs included,
    /// the query dropped and the path percent-decoded (issue #117).  Surrounding whitespace is
    /// trimmed, as [`classify`] trims it, so a `Url` or `OtherHost` carries what was classified.
    pub fn parse(url: &str, base_dir: Option<&Path>) -> Self {
        let url = url.trim();
        match classify(url) {
            Reference::Url => LinkTarget::Url(url.to_owned()),
            Reference::OtherHost => LinkTarget::OtherHost(url.to_owned()),
            Reference::ThisDocument { fragment } => {
                LinkTarget::Anchor(fragment.unwrap_or_default().to_owned())
            }
            Reference::Local { path, fragment } => LinkTarget::LocalFile {
                path: resolve_against(path, base_dir),
                fragment: fragment.map(str::to_owned),
            },
        }
    }

    /// Case-insensitive `.md` / `.markdown` check on a `LocalFile` (test helper).
    #[allow(dead_code)]
    pub fn is_markdown_file(&self) -> bool {
        match self {
            LinkTarget::LocalFile { path, .. } => path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| {
                    let lower = e.to_ascii_lowercase();
                    lower == "md" || lower == "markdown"
                })
                .unwrap_or(false),
            _ => false,
        }
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn local(path: &str) -> LinkTarget {
        LinkTarget::LocalFile {
            path: PathBuf::from(path),
            fragment: None,
        }
    }

    #[test]
    fn anchor_hash_fragment_classifies_as_anchor() {
        assert_eq!(
            LinkTarget::parse("#heading", None),
            LinkTarget::Anchor("heading".to_owned())
        );
    }

    #[test]
    fn empty_fragment_is_anchor() {
        assert_eq!(
            LinkTarget::parse("#", None),
            LinkTarget::Anchor(String::new())
        );
    }

    #[test]
    fn https_scheme_classifies_as_url() {
        assert_eq!(
            LinkTarget::parse("https://example.com/page", None),
            LinkTarget::Url("https://example.com/page".to_owned())
        );
    }

    #[test]
    fn mailto_scheme_classifies_as_url() {
        assert_eq!(
            LinkTarget::parse("mailto:a@b.c", None),
            LinkTarget::Url("mailto:a@b.c".to_owned())
        );
    }

    #[test]
    fn file_scheme_classifies_as_local_file() {
        assert_eq!(
            LinkTarget::parse("file:///abs/path.md", None),
            LinkTarget::LocalFile {
                path: PathBuf::from("/abs/path.md"),
                fragment: None,
            }
        );
    }

    #[test]
    fn relative_path_resolves_against_base_dir() {
        let base = PathBuf::from("/home/user/docs");
        assert_eq!(
            LinkTarget::parse("./sibling.md", Some(&base)),
            LinkTarget::LocalFile {
                path: base.join("./sibling.md"),
                fragment: None,
            }
        );
        assert_eq!(
            LinkTarget::parse("../other.md", Some(&base)),
            LinkTarget::LocalFile {
                path: base.join("../other.md"),
                fragment: None,
            }
        );
    }

    #[test]
    fn bare_filename_without_base_stays_relative() {
        assert_eq!(
            LinkTarget::parse("foo.md", None),
            LinkTarget::LocalFile {
                path: PathBuf::from("foo.md"),
                fragment: None,
            }
        );
    }

    #[test]
    fn absolute_path_is_not_rejoined_with_base() {
        let base = PathBuf::from("/home/user/docs");
        assert_eq!(
            LinkTarget::parse("/etc/hosts.md", Some(&base)),
            LinkTarget::LocalFile {
                path: PathBuf::from("/etc/hosts.md"),
                fragment: None,
            }
        );
    }

    #[test]
    fn windows_drive_letter_is_not_a_url_scheme() {
        let classified = LinkTarget::parse("C:/Users/name/doc.md", None);
        assert!(matches!(classified, LinkTarget::LocalFile { .. }));
    }

    #[test]
    fn is_markdown_file_matches_md_and_markdown() {
        let md = local("foo.md");
        let markdown = local("bar.Markdown");
        let other = local("baz.txt");
        assert!(md.is_markdown_file());
        assert!(markdown.is_markdown_file());
        assert!(!other.is_markdown_file());
        assert!(!LinkTarget::Anchor("x".into()).is_markdown_file());
        assert!(!LinkTarget::Url("https://x".into()).is_markdown_file());
    }
    #[test]
    fn markdown_link_with_fragment_splits_path_and_fragment() {
        let base = PathBuf::from("/home/user/docs");
        assert_eq!(
            LinkTarget::parse("editing.md#when-the-file-changes", Some(&base)),
            LinkTarget::LocalFile {
                path: base.join("editing.md"),
                fragment: Some("when-the-file-changes".to_owned()),
            }
        );
    }

    #[test]
    fn empty_trailing_fragment_is_dropped() {
        assert_eq!(LinkTarget::parse("foo.md#", None), local("foo.md"));
    }

    #[test]
    fn fragment_bearing_link_still_reads_as_markdown() {
        // Regression for issue #38.
        assert!(LinkTarget::parse("editing.md#section", None).is_markdown_file());
    }

    #[test]
    fn file_scheme_carries_a_fragment_too() {
        assert_eq!(
            LinkTarget::parse("file:///abs/path.md#intro", None),
            LinkTarget::LocalFile {
                path: PathBuf::from("/abs/path.md"),
                fragment: Some("intro".to_owned()),
            }
        );
    }

    #[test]
    fn relative_path_is_percent_decoded() {
        let base = PathBuf::from("/home/user/docs");
        assert_eq!(
            LinkTarget::parse("my%20notes.md", Some(&base)),
            LinkTarget::LocalFile {
                path: base.join("my notes.md"),
                fragment: None,
            }
        );
    }

    #[test]
    fn a_reference_to_another_host_is_refused() {
        for url in [
            "//host/share/a.md",
            "%2F%2Fhost/a.md",
            "file://host/a.md",
            r"file:\\host\share\a.md",
        ] {
            let base = PathBuf::from("/home/user/docs");
            assert_eq!(
                LinkTarget::parse(url, Some(&base)),
                LinkTarget::OtherHost(url.to_owned())
            );
        }
    }

    #[test]
    fn surrounding_whitespace_is_trimmed() {
        assert_eq!(
            LinkTarget::parse(" https://example.com ", None),
            LinkTarget::Url("https://example.com".into())
        );
        assert_eq!(
            LinkTarget::parse(" //host/a.md ", None),
            LinkTarget::OtherHost("//host/a.md".into())
        );
    }

    #[test]
    fn a_destination_without_a_path_is_an_anchor() {
        let base = PathBuf::from("/home/user/docs");
        let parse = |url| LinkTarget::parse(url, Some(&base));
        assert_eq!(parse("?v=2#intro"), LinkTarget::Anchor("intro".into()));
        assert_eq!(parse("?v=2"), LinkTarget::Anchor(String::new()));
    }

    #[test]
    fn a_localhost_file_url_is_local() {
        assert_eq!(
            LinkTarget::parse("file://localhost/abs/my%20notes.md#intro", None),
            LinkTarget::LocalFile {
                path: PathBuf::from("/abs/my notes.md"),
                fragment: Some("intro".into()),
            }
        );
    }

    #[test]
    fn remote_url_keeps_its_fragment_inline() {
        assert_eq!(
            LinkTarget::parse("https://example.com/p#frag", None),
            LinkTarget::Url("https://example.com/p#frag".to_owned())
        );
    }
}
