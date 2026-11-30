//! Link destinations, both directions: collecting the files the document's images name (where
//! the paste prompt infers a directory from) and escaping a path for writing back.

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use crate::image::local_path::{classify, Reference};
use crate::image::paste::is_rooted;
use crate::markdown::ast::{Block, Inline};

/// The file every image the document references by a relative path names — `..` segments
/// included — in document order, read as the image loader reads it ([`classify`]):
/// `my%20pics/a.png` is `my pics/a.png`.  Remote references are skipped, as are paths rooted
/// once decoded ([`is_rooted`]: `/abs`, `%2Fabs`, `C:/x`), the synthetic URLs of promoted
/// diagrams, and anything inside code, HTML or frontmatter — literal text, not references.
pub fn local_image_paths(blocks: &[Block]) -> Vec<String> {
    let mut urls = Vec::new();
    collect_blocks(blocks, &mut urls);
    urls.into_iter()
        .filter_map(|url| match classify(url) {
            Reference::Local { path, .. } => Some(path.to_string_lossy().into_owned()),
            _ => None,
        })
        .filter(|path| !is_rooted(path))
        .collect()
}

fn collect_blocks<'a>(blocks: &'a [Block], out: &mut Vec<&'a str>) {
    for block in blocks {
        match block {
            Block::Heading { inlines, .. } | Block::Paragraph { inlines, .. } => {
                collect_inlines(inlines, out);
            }
            Block::BlockQuote { blocks, .. } | Block::FootnoteDefinition { blocks, .. } => {
                collect_blocks(blocks, out);
            }
            Block::List { items, .. } => {
                for item in items {
                    collect_blocks(&item.blocks, out);
                }
            }
            Block::Table { headers, rows, .. } => {
                for cell in headers.iter().chain(rows.iter().flatten()) {
                    collect_inlines(cell, out);
                }
            }
            Block::ImageBlock { url, .. } if !crate::diagram::is_diagram_url(url) => {
                out.push(url);
            }
            Block::ImageBlock { .. }
            | Block::CodeBlock { .. }
            | Block::HorizontalRule { .. }
            | Block::Html(..)
            | Block::HtmlComment(..)
            | Block::MetadataBlock { .. } => {}
        }
    }
}

fn collect_inlines<'a>(inlines: &'a [Inline], out: &mut Vec<&'a str>) {
    for inline in inlines {
        match inline {
            Inline::Image { url, .. } => out.push(url),
            Inline::Bold(inner)
            | Inline::Italic(inner)
            | Inline::Strikethrough(inner)
            | Inline::Highlight(inner)
            | Inline::Link { text: inner, .. } => collect_inlines(inner, out),
            Inline::Text(_)
            | Inline::Code(_)
            | Inline::Html(_)
            | Inline::HtmlComment(_)
            | Inline::FootnoteReference { .. }
            | Inline::Math { .. }
            | Inline::SoftBreak
            | Inline::HardBreak => {}
        }
    }
}

/// Write `dest`, a file path, as a CommonMark link destination naming that file.  A destination is
/// read with its `?query` and `#fragment` cut off and the rest percent-decoded
/// ([`crate::image::local_path`]), so `%`, `#` and `?` are percent-encoded.  A plain destination
/// may not contain spaces and needs its parentheses balanced, so one containing whitespace, `(`,
/// `)`, `<` or `>` takes the angle-bracket form, inside which `<` and `>` are backslash-escaped.
/// In either form `&` is escaped, so it can't start an entity reference, as is a `\` the parser
/// would read as an escape (one before ASCII punctuation, or last); leading and trailing
/// whitespace is percent-encoded, since a destination is trimmed before it is read.  Anything
/// else is written as-is — the form a reader expects.
pub fn escape_destination(dest: &str) -> String {
    let dest = dest
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('?', "%3F");
    let core = dest.trim();
    let lead = &dest[..dest.len() - dest.trim_start().len()];
    let trail = &dest[lead.len() + core.len()..];
    let brackets = core
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>'));
    let mut out = String::with_capacity(dest.len() + 2);
    if brackets {
        out.push('<');
    }
    out.extend(utf8_percent_encode(lead, NON_ALPHANUMERIC));
    let mut chars = core.chars().peekable();
    while let Some(c) = chars.next() {
        let escape = match c {
            '&' => true,
            '<' | '>' => brackets,
            '\\' => chars.peek().is_none_or(char::is_ascii_punctuation),
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
    out.extend(utf8_percent_encode(trail, NON_ALPHANUMERIC));
    if brackets {
        out.push('>');
    }
    out
}

/// [`escape_destination`] for a destination written inside a GFM table cell, where an unescaped
/// `|` would end the cell.  Every `|` becomes `\|`: the table splits its cells before inline
/// parsing and turns `\|` back into `|` first, so this holds in both the plain and the
/// angle-bracket form.  `\|` is an ordinary backslash escape outside a table, so this is also safe
/// where a table *might* be — inside a container whose nested blocks the caller can't see.
pub fn escape_destination_in_table(dest: &str) -> String {
    escape_destination(dest).replace('|', r"\|")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse;

    /// The file a parsed destination names, as the image loader reads it.
    fn named_file(url: &str) -> String {
        match classify(url) {
            Reference::Local { path, .. } => path.to_string_lossy().into_owned(),
            other => panic!("{url:?} is not local: {other:?}"),
        }
    }

    fn urls(src: &str) -> Vec<String> {
        local_image_paths(&parse(src))
    }

    #[test]
    fn collects_images_from_every_markup_container() {
        let src = "\
![a](top.png)

Text with ![b](inline.png) inside.

- item ![c](list.png)

> ![d](quote.png)

| h |
|---|
| ![e](cell.png) |

[![f](linked.png)](https://example.com)

Note[^1].

[^1]: ![g](footnote.png)
";
        assert_eq!(
            urls(src),
            [
                "top.png",
                "inline.png",
                "list.png",
                "quote.png",
                "cell.png",
                "linked.png",
                "footnote.png"
            ]
        );
    }

    #[test]
    fn skips_code_html_and_non_local_references() {
        let src = "\
```
![a](code.png)
```

<img src=\"html.png\">

![b](https://example.com/remote.png)

![c](/abs/path.png)

![e](C:/drive.png)

![f](%2Fabs/decoded.png)

![g](#frag)

```mermaid
graph TD; A-->B
```
";
        assert!(urls(src).is_empty(), "{:?}", urls(src));
    }

    /// A shared image folder above the document is a relative reference like any other, so the
    /// paste prompt can propose it.
    #[test]
    fn keeps_references_through_a_parent_folder() {
        assert_eq!(urls("![a](../assets/a.png)"), vec!["../assets/a.png"]);
    }

    #[test]
    fn paths_are_decoded_like_the_loader() {
        assert_eq!(urls("![a](my%20pics/a.png?v=2)"), vec!["my pics/a.png"]);
    }

    #[test]
    fn plain_destinations_are_left_alone() {
        assert_eq!(escape_destination("images/a-b_c.png"), "images/a-b_c.png");
    }

    #[test]
    fn percent_hash_and_question_mark_are_encoded() {
        assert_eq!(escape_destination("a%20b#1?.png"), "a%2520b%231%3F.png");
    }

    #[test]
    fn escaped_destinations_round_trip_through_the_parser() {
        for dest in [
            "images/my shot.png",
            "images/image (1).png",
            "images/a)b.png",
            "images/<odd>.png",
            r"images/back\slash.png",
            "images/tab\there.png",
            "images/100%25 done.png",
            "images/a%.png",
            "images/c#1.png",
            "images/why?.png",
            r"images/a\*b.png",
            "images/trailing\\",
            "images/a&amp;b.png",
            "images/x.png ",
            " lead.png",
        ] {
            let src = format!("![]({})\n", escape_destination(dest));
            let blocks = parse(&src);
            let url = match blocks.as_slice() {
                [Block::ImageBlock { url, .. }] => url.as_str(),
                other => panic!("{dest:?} did not parse as one image: {other:?}"),
            };
            assert_eq!(named_file(url), dest, "source was {src:?}");
        }
    }

    #[test]
    fn table_destinations_round_trip_outside_a_table_too() {
        // The paste escapes `|` in every container, so `\|` must also unescape where no table
        // strips it first.
        for dest in ["images/a|b.png", "images/my shot|1.png"] {
            let src = format!("- ![]({})\n", escape_destination_in_table(dest));
            let blocks = parse(&src);
            let [Block::List { items, .. }] = blocks.as_slice() else {
                panic!("{dest:?} did not parse as one list: {blocks:?}");
            };
            match items[0].blocks.as_slice() {
                [Block::Paragraph { inlines, .. }] => match inlines.as_slice() {
                    [Inline::Image { url, .. }] => {
                        assert_eq!(named_file(url), dest, "source was {src:?}")
                    }
                    other => panic!("{dest:?} is not one image: {other:?}"),
                },
                other => panic!("{dest:?} is not one paragraph: {other:?}"),
            }
        }
    }

    #[test]
    fn table_destinations_round_trip_through_a_table_cell() {
        for dest in ["images/a.png", "images/a|b.png", "images/my shot|1.png"] {
            let src = format!(
                "| h | i |\n|---|---|\n| ![]({}) | x |\n",
                escape_destination_in_table(dest)
            );
            let blocks = parse(&src);
            let [Block::Table { rows, .. }] = blocks.as_slice() else {
                panic!("{dest:?} did not parse as one table: {blocks:?}");
            };
            assert_eq!(
                rows[0].len(),
                2,
                "the pipe must not split the cell: {src:?}"
            );
            match rows[0][0].as_slice() {
                [Inline::Image { url, .. }] => {
                    assert_eq!(named_file(url), dest, "source was {src:?}")
                }
                other => panic!("{dest:?} is not one image in its cell: {other:?}"),
            }
        }
    }

    mod prop {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            /// `escape_destination` is the inverse of the parser plus `classify`: any relative
            /// file name the paste prompt accepts comes back as the file it was written for.
            #[test]
            fn any_relative_file_name_round_trips(
                name in r#"[a-zA-Z0-9 ._()<>\\#%?&*!\[\]{}|~`'"\-é日]{1,12}"#,
            ) {
                let dest = format!("images/{name}");
                let src = format!("![]({})\n", escape_destination(&dest));
                let blocks = parse(&src);
                let [Block::ImageBlock { url, .. }] = blocks.as_slice() else {
                    return Err(TestCaseError::fail(format!("{src:?} parsed as {blocks:?}")));
                };
                prop_assert_eq!(named_file(url), dest, "source was {:?}", src);
            }

            /// The same, written in a table cell through `escape_destination_in_table`.
            #[test]
            fn any_relative_file_name_round_trips_through_a_table_cell(
                name in r#"[a-zA-Z0-9 ._()<>\\#%?&*!\[\]{}|~`'"\-é日]{1,12}"#,
            ) {
                let dest = format!("images/{name}");
                let src = format!(
                    "| h | i |\n|---|---|\n| ![]({}) | x |\n",
                    escape_destination_in_table(&dest)
                );
                let blocks = parse(&src);
                let [Block::Table { rows, .. }] = blocks.as_slice() else {
                    return Err(TestCaseError::fail(format!("{src:?} parsed as {blocks:?}")));
                };
                prop_assert_eq!(rows[0].len(), 2, "source was {:?}", src);
                let [Inline::Image { url, .. }] = rows[0][0].as_slice() else {
                    return Err(TestCaseError::fail(format!("{src:?}: cell is {:?}", rows[0][0])));
                };
                prop_assert_eq!(named_file(url), dest, "source was {:?}", src);
            }
        }
    }
}
