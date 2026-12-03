//! What a link or image destination names on this machine: the one reading of a local reference,
//! shared by the image loader, link following ([`crate::editor::link`]), the paste prompt's folder
//! guess and the HTML export, so a destination that resolves in one resolves in all of them.
//!
//! It reads a destination as a browser resolving it against a `file:` page does, and as GitHub
//! does: the `?query` and `#fragment` are dropped and the path percent-decoded, so
//! `my%20notes.md` names `my notes.md` (issue #117).  Lives in `image`, the lowest layer of the
//! four users, so none of them has to reach upward for it.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;

/// A link or image destination, classified by [`classify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference<'a> {
    /// A file on this machine: a relative or absolute path, or a `file:` URL.  `path` is
    /// percent-decoded and never empty.  `fragment` is the raw `#section`, still encoded (its
    /// consumer, `ParsedDoc::heading_line`, decodes it once); `None` when absent or empty.
    Local {
        path: PathBuf,
        fragment: Option<&'a str>,
    },
    /// No path at all (`#top`, `?v=2`, `#`): the document itself, as a browser reads it.
    /// `fragment` as for [`Reference::Local`].
    ThisDocument { fragment: Option<&'a str> },
    /// Another machine: `file://host/x`, a network path `//host/x` / `\\host\x`, or anything
    /// starting `\??\` (an NT path, such as `\??\UNC\host\x`, which Rust hands to Windows
    /// as-is), checked after decoding so `%2F%2Fhost` is one too.  On Windows that is a UNC path,
    /// which any file operation on it — even an existence check — opens an SMB connection to,
    /// offering the server the user's NTLM credentials.  Never read as local.
    OtherHost,
    /// A URL with any other scheme (`https:`, `mailto:`, `data:`).
    Url,
}

/// Classify `dest`, a link or image destination as the parser hands it over.  A `file:` URL is
/// read by [`file_url_path`].  A one-letter "scheme" is a Windows drive letter (`C:/x`), not a
/// URL.  The fragment is split off before decoding, so an encoded `%23` stays part of the file
/// name.  An escape that doesn't decode to UTF-8 leaves the path literal, so it still names
/// *some* file.
pub fn classify(dest: &str) -> Reference<'_> {
    let dest = dest.trim();
    let rest = match dest.get(..5) {
        Some(scheme) if scheme.eq_ignore_ascii_case("file:") => match file_url_path(&dest[5..]) {
            Some(path) => path,
            None => return Reference::OtherHost,
        },
        _ if has_url_scheme(dest) => return Reference::Url,
        _ => dest,
    };
    let (rest, fragment) = match rest.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment).filter(|f| !f.is_empty())),
        None => (rest, None),
    };
    let path = rest.split_once('?').map_or(rest, |(path, _)| path);
    let path = percent_decode(path);
    let slashes = ['/', '\\'];
    if path.starts_with(r"\??\")
        || path
            .strip_prefix(slashes)
            .is_some_and(|rest| rest.starts_with(slashes))
    {
        return Reference::OtherHost;
    }
    if path.is_empty() {
        return Reference::ThisDocument { fragment };
    }
    Reference::Local {
        path: PathBuf::from(path.as_ref()),
        fragment,
    }
}

/// `path`, a [`Reference::Local`] path, resolved against `base` (the referring document's folder)
/// when it is relative; an absolute path, or no `base`, leaves it as is.
pub fn resolve_against(path: PathBuf, base: Option<&Path>) -> PathBuf {
    match base {
        Some(base) if !path.is_absolute() => base.join(path),
        _ => path,
    }
}

/// True when `url` starts with an RFC 3986 scheme of two or more characters; one is a drive.
pub fn has_url_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    scheme.len() > 1
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The path of a `file:` URL, `rest` being what follows `file:`; `None` when it names another
/// host.  Read as the WHATWG URL standard reads it, so it refuses every host a browser would see
/// there: the scheme's case is ignored, `\` counts as `/` (`file:\\host\x` names
/// `host`), the host must be empty or `localhost`, and a drive letter in the host's place
/// (`file://C:/x`) begins the path.  On Windows `/C:/x` names `C:/x`.
fn file_url_path(rest: &str) -> Option<&str> {
    let is_slash = |b: &u8| matches!(b, b'/' | b'\\');
    let path = match rest.as_bytes() {
        [a, b, ..] if is_slash(a) && is_slash(b) => {
            let authority = &rest[2..];
            let end = authority
                .find(['/', '\\', '?', '#'])
                .unwrap_or(authority.len());
            match &authority.as_bytes()[..end] {
                [drive, b':'] if drive.is_ascii_alphabetic() => &rest[1..],
                [] => &authority[end..],
                host if host.eq_ignore_ascii_case(b"localhost") => &authority[end..],
                _ => return None,
            }
        }
        _ => rest,
    };
    Some(match path.as_bytes() {
        [slash, drive, b':', ..]
            if cfg!(windows) && is_slash(slash) && drive.is_ascii_alphabetic() =>
        {
            &path[1..]
        }
        _ => path,
    })
}

fn percent_decode(path: &str) -> Cow<'_, str> {
    percent_decode_str(path)
        .decode_utf8()
        .unwrap_or(Cow::Borrowed(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(dest: &str) -> Option<(String, Option<&str>)> {
        match classify(dest) {
            Reference::Local { path, fragment } => {
                Some((path.to_string_lossy().into_owned(), fragment))
            }
            _ => None,
        }
    }

    fn path(dest: &str) -> String {
        local(dest).expect("local").0
    }

    #[test]
    fn a_path_is_percent_decoded() {
        assert_eq!(path("my%20notes.md"), "my notes.md");
        assert_eq!(path("/abs/my%20file.pdf"), "/abs/my file.pdf");
        assert_eq!(path("file:///abs/my%20file.pdf"), "/abs/my file.pdf");
    }

    #[test]
    fn the_query_and_fragment_are_dropped_from_the_path() {
        assert_eq!(
            local("../x.png?v=2#top"),
            Some(("../x.png".into(), Some("top")))
        );
        assert_eq!(local("a.md#"), Some(("a.md".into(), None)));
    }

    #[test]
    fn a_destination_without_a_path_is_this_document() {
        for (dest, fragment) in [
            ("#top", Some("top")),
            ("?v=2#top", Some("top")),
            ("?v=2", None),
            ("#", None),
            ("", None),
        ] {
            assert_eq!(
                classify(dest),
                Reference::ThisDocument { fragment },
                "{dest:?}"
            );
        }
    }

    #[test]
    fn an_encoded_hash_stays_in_the_file_name() {
        assert_eq!(
            local("c%23%20notes.md#intro"),
            Some(("c# notes.md".into(), Some("intro")))
        );
    }

    #[test]
    fn the_fragment_is_left_encoded() {
        assert_eq!(
            local("a.md#%E6%97%A5"),
            Some(("a.md".into(), Some("%E6%97%A5")))
        );
    }

    #[test]
    fn a_non_utf8_escape_leaves_the_path_literal() {
        assert_eq!(path("a%20b%FF.png"), "a%20b%FF.png");
    }

    #[test]
    fn file_urls_take_any_case_and_a_localhost_host() {
        assert_eq!(path("FILE:///abs/x.png"), "/abs/x.png");
        assert_eq!(path("file://LocalHost/abs/x.png"), "/abs/x.png");
        let drive = if cfg!(windows) {
            "C:/x.png"
        } else {
            "/C:/x.png"
        };
        assert_eq!(path("file:///C:/x.png"), drive);
        assert_eq!(path("file:/abs/x.png"), "/abs/x.png");
    }

    /// The WHATWG reading of `file://C:/x`: the drive begins the path, it is not a host.
    #[test]
    fn a_drive_letter_in_the_host_place_is_the_path() {
        let drive = if cfg!(windows) {
            "C:/x.png"
        } else {
            "/C:/x.png"
        };
        assert_eq!(path("file://C:/x.png"), drive);
        if cfg!(windows) {
            assert_eq!(path(r"file://C:\x.png"), r"C:\x.png");
        }
    }

    #[test]
    fn a_drive_letter_is_not_a_scheme() {
        assert_eq!(path("C:/x.png"), "C:/x.png");
        assert_eq!(path(r"C:\x.png"), r"C:\x.png");
    }

    #[test]
    fn other_schemes_are_urls() {
        for dest in [
            "https://example.com/x.png",
            "ftp://h/x",
            "mailto:a@b.c",
            "data:,x",
        ] {
            assert_eq!(classify(dest), Reference::Url, "{dest}");
        }
    }

    #[test]
    fn a_reference_to_another_host_is_never_local() {
        for dest in [
            "//host/share/x.png",
            r"\\host\share\x.png",
            r"/\host/x.png",
            "%2F%2Fhost/x.png",
            "%5C%5Chost/x.png",
            "file://host/share/x.png",
            "file:////host/share/x.png",
            "file://localhost.evil.example/x.png",
            r"file:\\host\share\x.png",
            r"file:/\host/x.png",
            r"FILE:\/host/x.png",
            "file:%2F%2Fhost/x.png",
            "file:///%2F%2Fhost/x.png",
            // `\??\UNC\host\share\x.png`: a literal `?` would start the query.
            "%5C%3F%3F%5CUNC%5Chost%5Cshare%5Cx.png",
            "file:%5C%3F%3F%5CUNC%5Chost%5Cshare%5Cx.png",
        ] {
            assert_eq!(classify(dest), Reference::OtherHost, "{dest}");
        }
    }

    mod prop {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            /// However a destination is spelled, a path that names another host once decoded
            /// is never handed out as local.
            #[test]
            fn a_local_path_never_starts_with_two_separators(
                dest in r"(file:)?([/\\]|%2[Ff]|%5[Cc]){0,3}[a-z?#%/\\.:]{0,12}",
            ) {
                if let Reference::Local { path, .. } = classify(&dest) {
                    let path = path.to_string_lossy();
                    let mut chars = path.chars();
                    let sep = |c: Option<char>| matches!(c, Some('/' | '\\'));
                    prop_assert!(!(sep(chars.next()) && sep(chars.next())), "{dest:?} → {path:?}");
                }
            }
        }
    }
}
