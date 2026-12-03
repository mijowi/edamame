//! The post-parse pass that pairs a top-level `<details>` opener with its `</details>` closer,
//! turning them into [`Block::DetailsOpen`] and [`Block::DetailsClose`] while the body stays the
//! top-level blocks between them; and [`resolve_details`], which numbers the sections, settles
//! each one's open / closed state, and says where every block sits among them ([`Fold`]).  The
//! recognizers are `markdown::details`'; the model is in `docs/dev/details.md`.

use std::collections::VecDeque;
use std::ops::Range;

use crate::markdown::ast::{to_u32, Block};
use crate::markdown::details::{self, DetailsId, DetailsState, Fold, MAX_DETAILS_DEPTH};
use crate::markdown::html_comment;

/// The top-level blocks' positions, which grouping rewrites alongside the blocks, keeping them
/// 1:1.
pub struct TopLevel<'a> {
    pub ranges: &'a mut Vec<Range<usize>>,
    pub line_starts: &'a [usize],
}

/// Pair every top-level `<details>` section.  An opener never closed stays as it was: raw HTML
/// that renders as before.  Sections inside a list, quote or footnote aren't looked for, and
/// stay raw HTML too.
///
/// Must run after `promote_html_comments`: a `</details>` with a comment under it is one HTML
/// block, split here, and the comment promoted by this pass.
pub fn group_details(blocks: &mut Vec<Block>, top: TopLevel<'_>) {
    if !blocks.iter().any(is_opener) {
        return;
    }
    let ranges = std::mem::take(top.ranges);
    debug_assert_eq!(ranges.len(), blocks.len());
    let items = std::mem::take(blocks)
        .into_iter()
        .zip(ranges)
        .map(|(block, range)| Item {
            block,
            range,
            dropped: false,
        })
        .collect();
    for item in group(items, top.line_starts) {
        if !item.dropped {
            blocks.push(item.block);
            top.ranges.push(item.range);
        }
    }
}

/// Number every section in document order, settle whether each is collapsed under `state`, and
/// return each top-level block's [`Fold`].
pub fn resolve_details(blocks: &mut [Block], state: &DetailsState) -> Vec<Fold> {
    let mut folds = Vec::with_capacity(blocks.len());
    // Whether each enclosing section is collapsed, innermost last.
    let mut open: Vec<bool> = Vec::new();
    let mut collapsed_around = 0usize;
    let mut next = 0u32;
    for block in blocks {
        let depth = to_u8(open.len());
        match block {
            Block::DetailsOpen {
                id,
                open: attr,
                collapsed,
                ..
            } => {
                *id = DetailsId(next);
                next += 1;
                *collapsed = !state.expanded(*id, *attr);
                folds.push(Fold {
                    depth,
                    hidden: collapsed_around > 0,
                });
                collapsed_around += usize::from(*collapsed);
                open.push(*collapsed);
            }
            Block::DetailsClose { .. } => {
                // Its own section's: a collapsed one hides its closer too.
                let own = open.pop().unwrap_or(false);
                let hidden = collapsed_around > 0;
                collapsed_around -= usize::from(own);
                folds.push(Fold {
                    depth: to_u8(open.len()),
                    hidden,
                });
            }
            _ => folds.push(Fold {
                depth,
                hidden: collapsed_around > 0,
            }),
        }
    }
    folds
}

fn to_u8(n: usize) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

// ── Grouping ──────────────────────────────────────────────────────────────

struct Item {
    block: Block,
    range: Range<usize>,
    /// Merged into the opener before it (a standalone `<summary>` block): left out of the output.
    dropped: bool,
}

/// A section being collected: its opener seen, its closer not yet.
struct Frame {
    /// The opener's index in the output.
    at: usize,
    open: bool,
    summary: Option<String>,
    /// The index of a standalone `<summary>` block right after the opener.
    summary_at: Option<usize>,
}

/// What a block is to the grouping pass.
enum Tag {
    Opener(details::Opener),
    /// A standalone `<summary>` block right after an opener.
    Summary(String),
    Closer,
    Other,
}

/// Pair the openers and closers in `items`, nested sections by depth.  A section that would nest
/// past [`MAX_DETAILS_DEPTH`] stays raw HTML, opener and closer alike, so the sections around it
/// still pair.
fn group(items: Vec<Item>, line_starts: &[usize]) -> Vec<Item> {
    let mut queue: VecDeque<Item> = items.into();
    let mut out: Vec<Item> = Vec::with_capacity(queue.len());
    let mut stack: Vec<Frame> = Vec::new();
    // Openers left raw for depth, whose closers are left raw too.
    let mut too_deep = 0usize;
    while let Some(item) = queue.pop_front() {
        let html = match &item.block {
            Block::Html(html, _) => Some(html.as_str()),
            _ => None,
        };
        let wants_summary = stack
            .last()
            .is_some_and(|f| f.at + 1 == out.len() && f.summary.is_none());
        let kind = if let Some(opener) = html.and_then(details::parse_opener) {
            Tag::Opener(opener)
        } else if let Some(summary) = html
            .filter(|_| wants_summary)
            .and_then(details::parse_summary_only)
        {
            Tag::Summary(summary)
        } else if html.is_some_and(details::is_closer) {
            Tag::Closer
        } else {
            Tag::Other
        };
        match kind {
            Tag::Opener(_) if stack.len() >= MAX_DETAILS_DEPTH => {
                too_deep += 1;
                out.push(item);
            }
            Tag::Opener(opener) => {
                stack.push(Frame {
                    at: out.len(),
                    open: opener.open,
                    summary: opener.summary,
                    summary_at: None,
                });
                out.push(item);
            }
            Tag::Summary(summary) => {
                let frame = stack.last_mut().expect("a summary is wanted by a frame");
                frame.summary = Some(summary);
                frame.summary_at = Some(out.len());
                out.push(item);
            }
            Tag::Closer if too_deep > 0 || !stack.is_empty() => {
                // Its first line alone: lines under it in the same block are grouped in turn.
                let (closer, tail) = split_closer(item, line_starts);
                if let Some(tail) = tail {
                    queue.push_front(tail);
                }
                if too_deep > 0 {
                    too_deep -= 1;
                    out.push(closer);
                } else {
                    let frame = stack.pop().expect("checked non-empty");
                    close(&mut out, frame, line_starts);
                    out.push(Item {
                        block: Block::DetailsClose { span: 0..1 },
                        range: closer.range,
                        dropped: false,
                    });
                }
            }
            Tag::Closer | Tag::Other => out.push(item),
        }
    }
    // Openers never closed stay raw, their summary blocks with them.
    out
}

/// Turn a closed frame's opener (and summary block) into one [`Block::DetailsOpen`].
fn close(out: &mut [Item], frame: Frame, line_starts: &[usize]) {
    let line_of = |byte: usize| {
        line_starts
            .partition_point(|&s| s <= byte)
            .saturating_sub(1)
    };
    let opener_line = line_of(out[frame.at].range.start);
    let mut head_end = out[frame.at].block.span().end;
    if let Some(at) = frame.summary_at {
        let summary = &mut out[at];
        summary.dropped = true;
        let delta = to_u32(line_of(summary.range.start) - opener_line);
        head_end = delta + summary.block.span().end;
        let end = summary.range.end;
        out[frame.at].range.end = end;
    }
    out[frame.at].block = Block::DetailsOpen {
        id: DetailsId::default(),
        summary: frame.summary.unwrap_or_default(),
        open: frame.open,
        collapsed: false,
        span: 0..head_end.max(1),
    };
}

/// A closer's `</details>` line, and the lines after it in the same HTML block as a block of
/// their own (a comment directly under it, #107; another closer), to be grouped in turn.
fn split_closer(item: Item, line_starts: &[usize]) -> (Item, Option<Item>) {
    let Block::Html(html, src) = &item.block else {
        return (item, None);
    };
    let Some(nl) = html.find('\n') else {
        return (item, None);
    };
    let (first, rest) = html.split_at(nl + 1);
    if rest.trim().is_empty() || src.len() < 2 {
        return (item, None);
    }
    let (head_src, mut tail_src) = src.split_at(1);
    // A top-level block of its own anchors at its own first line.
    tail_src.first = 0;
    let range = item.range.clone();
    let line = line_starts
        .partition_point(|&s| s <= range.start)
        .saturating_sub(1);
    let split = line_starts
        .get(line + 1)
        .copied()
        .unwrap_or(range.end)
        .clamp(range.start, range.end);
    let tail = if html_comment::is_comment_only(rest) {
        Block::HtmlComment(rest.to_string(), tail_src)
    } else {
        Block::Html(rest.to_string(), tail_src)
    };
    (
        Item {
            block: Block::Html(first.to_string(), head_src),
            range: range.start..split,
            dropped: false,
        },
        Some(Item {
            block: tail,
            range: split..range.end,
            dropped: false,
        }),
    )
}

fn is_opener(block: &Block) -> bool {
    matches!(block, Block::Html(html, _) if details::parse_opener(html).is_some())
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use crate::markdown::details::{DetailsState, Fold};
    use crate::markdown::{parse_document, promote_html_comments, Block, DocParse};

    use super::{group_details, resolve_details, TopLevel};

    /// `src` grouped, with its ranges.
    fn grouped(src: &str) -> (Vec<Block>, Vec<std::ops::Range<usize>>) {
        let DocParse {
            mut blocks,
            mut ranges,
            line_starts,
            ..
        } = parse_document(src);
        promote_html_comments(&mut blocks);
        group_details(
            &mut blocks,
            TopLevel {
                ranges: &mut ranges,
                line_starts: &line_starts,
            },
        );
        (blocks, ranges)
    }

    /// `(summary, open, span)` of a `Block::DetailsOpen`.
    fn opener(block: &Block) -> (&str, bool, std::ops::Range<u32>) {
        let Block::DetailsOpen {
            summary,
            open,
            span,
            ..
        } = block
        else {
            panic!("not an opener: {block:?}");
        };
        (summary, *open, span.clone())
    }

    fn is_close(block: &Block) -> bool {
        matches!(block, Block::DetailsClose { .. })
    }

    #[test]
    fn pairs_opener_and_closer_around_a_flat_body() {
        let src = "<details>\n<summary>Click</summary>\n\nHidden **text**.\n\n</details>\n";
        let (blocks, ranges) = grouped(src);
        assert_eq!(blocks.len(), 3);
        assert_eq!(opener(&blocks[0]), ("Click", false, 0..2));
        assert!(matches!(&blocks[1], Block::Paragraph { src, .. } if src.first == 0));
        assert!(is_close(&blocks[2]));
        // A range runs on over the blank lines after its block, as every top-level one does.
        assert_eq!(
            src[ranges[0].clone()].trim_end(),
            "<details>\n<summary>Click</summary>"
        );
        assert_eq!(&src[ranges[2].clone()], "</details>\n");
    }

    #[test]
    fn a_summary_after_a_blank_line_joins_the_head() {
        let src = "<details open>\n\n<summary>S</summary>\n\nbody\n\n</details>\n";
        let (blocks, ranges) = grouped(src);
        assert_eq!(blocks.len(), 3);
        assert_eq!(opener(&blocks[0]), ("S", true, 0..3));
        assert_eq!(ranges.len(), 3);
        assert!(src[ranges[0].clone()].trim_end().ends_with("</summary>"));
    }

    #[test]
    fn no_summary() {
        let (blocks, _) = grouped("<details>\n\nbody\n\n</details>\n");
        assert_eq!(opener(&blocks[0]), ("", false, 0..1));
    }

    #[test]
    fn an_unclosed_opener_stays_raw() {
        let src = "<details>\n\n<summary>S</summary>\n\nbody\n";
        let (blocks, ranges) = grouped(src);
        let raw = parse_document(src);
        let mut raw_blocks = raw.blocks;
        promote_html_comments(&mut raw_blocks);
        assert_eq!(blocks, raw_blocks);
        assert_eq!(ranges, raw.ranges);
    }

    #[test]
    fn the_compact_form_stays_raw() {
        let src = "<details><summary>S</summary>\nbody\n</details>\n";
        assert!(matches!(grouped(src).0.as_slice(), [Block::Html(..)]));
    }

    #[test]
    fn a_stray_closer_stays_raw() {
        let (blocks, _) = grouped("text\n\n</details>\n");
        assert!(matches!(
            blocks.as_slice(),
            [Block::Paragraph { .. }, Block::Html(..)]
        ));
    }

    #[test]
    fn sections_inside_containers_stay_raw() {
        let (blocks, _) = grouped("> <details>\n>\n> quoted\n>\n> </details>\n");
        let Block::BlockQuote { blocks: quoted, .. } = &blocks[0] else {
            panic!("{blocks:?}");
        };
        assert!(matches!(quoted[0], Block::Html(..)));
    }

    #[test]
    fn nested_sections_pair_by_depth() {
        let src = "<details>\n\n<details>\n\ninner\n\n</details>\n\nouter\n\n</details>\n";
        let (blocks, _) = grouped(src);
        assert_eq!(blocks.len(), 6);
        assert!(matches!(blocks[0], Block::DetailsOpen { .. }));
        assert!(matches!(blocks[1], Block::DetailsOpen { .. }));
        assert!(is_close(&blocks[3]));
        assert!(is_close(&blocks[5]));
    }

    #[test]
    fn a_comment_under_the_closer_is_split_off() {
        let src = "<details>\n\nbody\n\n</details>\n<!-- c -->\n\nafter\n";
        let (blocks, ranges) = grouped(src);
        assert!(is_close(&blocks[2]));
        assert!(
            matches!(&blocks[3], Block::HtmlComment(body, s) if body == "<!-- c -->\n" && s.first == 0)
        );
        assert_eq!(&src[ranges[2].clone()], "</details>\n");
        assert!(src[ranges[3].clone()].starts_with("<!-- c -->"));
    }

    #[test]
    fn two_closers_in_one_block_close_two_sections() {
        let src = "<details>\n\n<details>\n\nx\n\n</details>\n</details>\n";
        let (blocks, ranges) = grouped(src);
        assert!(blocks[3..].iter().all(is_close), "{blocks:?}");
        assert_eq!(blocks.len(), ranges.len());
    }

    #[test]
    fn a_section_too_deep_stays_raw_and_the_rest_still_pair() {
        let depth = crate::markdown::details::MAX_DETAILS_DEPTH + 1;
        let src = "<details>\n\n".repeat(depth) + "x\n\n" + &"</details>\n\n".repeat(depth);
        let (blocks, _) = grouped(&src);
        let opens = blocks
            .iter()
            .filter(|b| matches!(b, Block::DetailsOpen { .. }))
            .count();
        let closes = blocks.iter().filter(|b| is_close(b)).count();
        assert_eq!((opens, closes), (depth - 1, depth - 1));
        assert!(matches!(blocks[depth - 1], Block::Html(..)));
    }

    #[test]
    fn folds_say_depth_and_what_is_hidden() {
        let src = "<details>\n\n<details open>\n\nx\n\n</details>\n\n</details>\n\nafter\n";
        let (mut blocks, _) = grouped(src);
        let folds = resolve_details(&mut blocks, &DetailsState::default());
        let fold = |depth, hidden| Fold { depth, hidden };
        assert_eq!(
            folds,
            [
                fold(0, false),
                fold(1, true),
                fold(2, true),
                fold(1, true),
                fold(0, true),
                fold(0, false),
            ]
        );
        let folds = resolve_details(&mut blocks, &DetailsState::all_expanded());
        assert!(folds.iter().all(|f| !f.hidden));
        assert_eq!(folds[2].depth, 2);
    }

    #[test]
    fn ids_number_every_section_in_document_order() {
        let src = "<details>\n\n<details>\n\nx\n\n</details>\n\n</details>\n\n<details>\n\ny\n\n</details>\n";
        let (mut blocks, _) = grouped(src);
        resolve_details(&mut blocks, &DetailsState::default());
        let ids: Vec<u32> = blocks
            .iter()
            .filter_map(|b| match b {
                Block::DetailsOpen { id, .. } => Some(id.0),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [0, 1, 2]);
    }
}
