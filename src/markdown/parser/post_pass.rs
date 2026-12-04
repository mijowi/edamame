//! AST post-passes that run after `parse_raw`, reshaping pulldown-cmark's block list for
//! the renderer: image paragraphs and mermaid code blocks become `Block::ImageBlock`,
//! pure-comment HTML becomes `Block::HtmlComment`, trailing `<!-- tui-columns -->`
//! comments fold into preceding tables.  Every promotion carries the replaced block's
//! [`SrcLines`] across.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;

use crate::diagram::DiagramSource;
use crate::markdown::ast::{to_u32, Block, Inline, SrcLines};
use crate::markdown::html_comment;

// ── Figures inside containers ─────────────────────────────────────────────
//
// An image, a diagram or a `$$` formula promotes at any depth: inside a list item, a quote or a
// footnote as well as at the top level.  A top-level figure reveals as a block of its own when
// the cursor enters it (`EditorState::image_reveal`); a nested one is instead left unpromoted
// while the cursor is on it ([`Hold`]), so it shows as its source and reveals line by line like
// the rest of its container.

/// The nested figure the cursor is revealing, which a promotion pass leaves as its source: the
/// leaf of top-level block `block` covering block-relative line `line`.
#[derive(Clone, Copy)]
pub struct Hold<'a> {
    pub block: usize,
    pub line: u32,
    /// The block's first source line, absolute.
    pub base: usize,
    /// The absolute source lines of the figure a pass found there and left.
    pub held: &'a Cell<Option<Range<usize>>>,
}

impl<'a> Hold<'a> {
    /// The hold on absolute source line `line`, given the top-level blocks' current `ranges`
    /// and the source's `line_starts`.
    pub fn locate(
        line: usize,
        ranges: &[Range<usize>],
        line_starts: &[usize],
        held: &'a Cell<Option<Range<usize>>>,
    ) -> Option<Self> {
        let line_of = |byte: usize| {
            line_starts
                .partition_point(|&s| s <= byte)
                .saturating_sub(1)
        };
        let block = ranges.iter().position(|r| {
            r.start <= line_starts.get(line).copied().unwrap_or(usize::MAX)
                && line_of(r.end.saturating_sub(1).max(r.start)) >= line
        })?;
        let base = line_of(ranges[block].start);
        Some(Self {
            block,
            line: to_u32(line.checked_sub(base)?),
            base,
            held,
        })
    }

    /// The hold, when it is inside top-level block `i`.
    fn in_block(hold: Option<Self>, i: usize) -> Option<Self> {
        hold.filter(|h| h.block == i)
    }
}

/// A figure inside a container, as [`promote_nested_figures`] finds it.
#[derive(Clone, Copy)]
enum NestedFigure {
    Image,
    Diagram,
    Math,
}

impl NestedFigure {
    /// The figure `block` promotes to, if any: an image-only paragraph, and with `diagrams` a
    /// `mermaid` fence or a paragraph of exactly one `$$` formula (stacked formulas stay a
    /// paragraph in a container).
    fn of(block: &Block, diagrams: bool) -> Option<Self> {
        match block {
            Block::Paragraph { inlines, .. } => {
                if extract_lone_image(inlines).is_some() {
                    Some(Self::Image)
                } else if diagrams
                    && collect_display_math_only(inlines).is_some_and(|f| f.len() == 1)
                {
                    Some(Self::Math)
                } else {
                    None
                }
            }
            Block::CodeBlock { .. } if diagrams && is_mermaid_fence(block) => Some(Self::Diagram),
            _ => None,
        }
    }
}

/// Promote every figure inside a container (list item, quote, footnote) at any depth: image-only
/// paragraphs, and with `diagrams` `mermaid` fences and single-formula `$$` paragraphs too.  The
/// [`Hold`]'s figure is left as its source and recorded as held.  Top-level figures are the
/// top-level passes' ([`promote_image_paragraphs`], [`promote_diagram_code_blocks`],
/// [`promote_display_math_paragraphs`]).  Returns the diagrams' `url → DiagramSource` map.
///
/// One walk for all three kinds, and only into the top-level blocks `may_hold` accepts:
/// `ParsedDoc` answers from the byte offsets the parser recorded
/// ([`super::DocParse::figure_offsets`]), so a document without nested figures skips the walk.
/// In place, so the top-level ranges stay 1:1.
pub fn promote_nested_figures(
    blocks: &mut [Block],
    mut may_hold: impl FnMut(usize) -> bool,
    hold: Option<Hold<'_>>,
    diagrams: bool,
) -> HashMap<String, DiagramSource> {
    let mut sources = HashMap::new();
    for (i, block) in blocks.iter_mut().enumerate() {
        if is_container(block) && may_hold(i) {
            promote_in_containers(block, Hold::in_block(hold, i), diagrams, &mut sources);
        }
    }
    sources
}

/// Whether `range` holds one of `figure_offsets` ([`super::DocParse::figure_offsets`], sorted):
/// `ParsedDoc`'s `may_hold` for [`promote_nested_figures`].
pub fn holds_figure(range: &Range<usize>, figure_offsets: &[usize]) -> bool {
    let first = figure_offsets.partition_point(|&o| o < range.start);
    figure_offsets.get(first).is_some_and(|&o| o < range.end)
}

fn is_container(block: &Block) -> bool {
    matches!(
        block,
        Block::BlockQuote { .. } | Block::FootnoteDefinition { .. } | Block::List { .. }
    )
}

/// [`promote_nested_figures`] over one container, recursively.
fn promote_in_containers(
    block: &mut Block,
    hold: Option<Hold<'_>>,
    diagrams: bool,
    sources: &mut HashMap<String, DiagramSource>,
) {
    for_each_child_list(block, |children| {
        for child in children.iter_mut() {
            if is_container(child) {
                promote_in_containers(child, hold, diagrams, sources);
                continue;
            }
            let Some(figure) = NestedFigure::of(child, diagrams) else {
                continue;
            };
            if let Some(hold) = hold {
                let span = child.span();
                if span.contains(&hold.line) {
                    let base = hold.base;
                    hold.held
                        .set(Some(base + span.start as usize..base + span.end as usize));
                    continue;
                }
            }
            match figure {
                NestedFigure::Image => promote_image(child),
                NestedFigure::Diagram => promote_mermaid(child, sources),
                NestedFigure::Math => promote_lone_formula(child, sources),
            }
        }
    });
}

/// Collapse a `Block::Paragraph` whose only substantive inline is an `Inline::Image` into
/// a `Block::ImageBlock`.  Top-level blocks only: nested ones are [`promote_nested_figures`]'s.
/// In place, so the top-level ranges stay 1:1.
pub fn promote_image_paragraphs(blocks: &mut [Block]) {
    blocks.iter_mut().for_each(promote_image);
}

/// `block` as an image block, if it is an image-only paragraph.
fn promote_image(block: &mut Block) {
    if let Block::Paragraph { inlines, src } = block {
        if let Some((alt, url)) = extract_lone_image(inlines) {
            let src = std::mem::take(src);
            *block = Block::ImageBlock { alt, url, src };
        }
    }
}

/// Replace every top-level `mermaid`-tagged fenced code block with a synthetic
/// `Block::ImageBlock`, returning the `url → DiagramSource` map so `ParsedDoc` can hand the
/// source to the decode worker.  Nested fences are [`promote_nested_figures`]'s.
///
/// Only the bare `mermaid` tag is matched (not `mermaidjs`, `diagram`, …): GitHub and
/// mermaid.js accept only that, so accepting more would render here what falls back to a
/// code block everywhere else.  Called only from
/// [`crate::document::ParsedDoc::build_with_overrides`], so `parse`'s other consumers
/// still see the raw code block.
pub fn promote_diagram_code_blocks(blocks: &mut [Block]) -> HashMap<String, DiagramSource> {
    let mut sources = HashMap::new();
    for block in blocks.iter_mut() {
        if is_mermaid_fence(block) {
            promote_mermaid(block, &mut sources);
        }
    }
    sources
}

/// Whether `block` is a `mermaid` fence, the tag matched case-insensitively.
fn is_mermaid_fence(block: &Block) -> bool {
    matches!(
        block,
        Block::CodeBlock { language: Some(lang), .. } if is_mermaid_tag(lang)
    )
}

/// Whether a fence's info string names `mermaid`.  The parser's figure offsets
/// ([`super::DocParse::figure_offsets`]) and the promotion share it, so they can't disagree.
pub(super) fn is_mermaid_tag(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("mermaid")
}

/// `block`, a `mermaid` fence, as a diagram image block, its source added to `sources`.
fn promote_mermaid(block: &mut Block, sources: &mut HashMap<String, DiagramSource>) {
    let placeholder = Block::HorizontalRule {
        src: SrcLines::default(),
    };
    let Block::CodeBlock { content, src, .. } = std::mem::replace(block, placeholder) else {
        // Unreachable per `is_mermaid_fence`; a safe fallback rather than a panic.
        return;
    };
    let source = DiagramSource::Mermaid(content);
    let url = crate::diagram::synthetic_url(&source);
    sources.insert(url.clone(), source);
    *block = Block::ImageBlock {
        alt: "mermaid diagram".to_string(),
        url,
        src,
    };
}

/// `block`, a paragraph of exactly one `$$` formula, as a math image block keeping its own
/// [`SrcLines`], its source added to `sources`.
fn promote_lone_formula(block: &mut Block, sources: &mut HashMap<String, DiagramSource>) {
    let Block::Paragraph { inlines, src } = block else {
        return;
    };
    let Some(&[formula]) = collect_display_math_only(inlines).as_deref() else {
        return;
    };
    let diagram_source = DiagramSource::Latex(formula.to_owned());
    let url = crate::diagram::synthetic_url(&diagram_source);
    sources.insert(url.clone(), diagram_source);
    let src = std::mem::take(src);
    *block = Block::ImageBlock {
        alt: "math".to_string(),
        url,
        src,
    };
}

/// Rescue a `$$…$$`-delimited paragraph that pulldown-cmark left as plain text.
///
/// pulldown-cmark's math extension tracks brace nesting: a `$$` closing delimiter that falls
/// inside an unbalanced `{ … }` group is not treated as a delimiter, so a formula like
/// `$$x^{123$$` (a half-typed `x^{123}`) never becomes `Event::DisplayMath` — it is emitted as
/// bare `Text`/`SoftBreak` inlines instead.  Mid-typing, that means a `$$…$$` block silently stops
/// being math the instant a brace is left open: it is no longer promoted, its reserved image rows
/// vanish, and the formula reflows to prose — snapping back only once the brace is closed.
///
/// This runs before [`promote_display_math_paragraphs`] / [`split_display_math_paragraphs`] and
/// rewrites such a paragraph back into a single `Inline::Math { display: true }`, so it flows
/// through the normal promotion and keeps its reserved rows.  The render then fails cleanly on the
/// invalid LaTeX (placeholder / persisted preview band), exactly like any other broken formula —
/// the block stays a stable, reserved figure the whole time the braces are unbalanced.
///
/// Deliberately conservative: only a paragraph whose *source* is exactly one `$$ … $$` pair (no
/// interior `$$`, non-empty body), and never one pulldown already parsed as display math.  The
/// carved `inner` matches pulldown's own source convention — the delimiters stripped, interior
/// whitespace (including the delimiter-line newlines) kept — so `split_math_ranges` and
/// `display_math_block_body` treat it identically to a formula pulldown parsed itself.
pub fn reconstruct_broken_display_math(
    blocks: &mut [Block],
    real_ranges: &[Range<usize>],
    source: &str,
) {
    for (block, range) in blocks.iter_mut().zip(real_ranges) {
        let Block::Paragraph { inlines, src } = block else {
            continue;
        };
        // Already recognized as display math — pulldown got it right, leave it.
        if collect_display_math_only(inlines).is_some() {
            continue;
        }
        let Some(raw) = source.get(range.clone()) else {
            continue;
        };
        let trimmed = raw.trim_matches(|c: char| c.is_ascii_whitespace());
        let Some(inner) = trimmed
            .strip_prefix("$$")
            .and_then(|body| body.strip_suffix("$$"))
        else {
            continue;
        };
        // One `$$…$$` pair with a body: an interior `$$` means multiple formulas or prose, which
        // we leave to pulldown's own (correct) handling.
        if inner.is_empty() || inner.contains("$$") {
            continue;
        }
        *inlines = vec![Inline::Math {
            source: inner.to_string(),
            display: true,
        }];
        // One formula is one atomic inline, its columns recorded by [`with_formula_cols`] as for
        // a formula pulldown-cmark parsed itself.
        let lines = range_lines(source, range);
        let first = src.first as usize;
        *src = with_formula_cols(src, formula_block_body(inner).as_deref(), |k| {
            lines.get(first + k).copied().unwrap_or("")
        });
    }
}

/// Replace every display-math-only paragraph (one or more `Inline::Math { display: true }`,
/// separated by breaks and whitespace-only text) with one synthetic `Block::ImageBlock` **per
/// formula**, URL `diagram-math-<sha256(source)>`.  Returns the `url → DiagramSource` map, merged
/// into [`promote_diagram_code_blocks`]'s so `ParsedDoc` attaches the source to `ImageBlockInfo`
/// for the decode worker.
///
/// pulldown-cmark folds stacked `$$...$$` blocks (no blank line between) into one paragraph of
/// `[Math, SoftBreak, Math]`; this re-splits it into one image block per formula, `real_ranges`
/// rewritten to stay 1:1 with `blocks`.  Paragraphs mixing math with other inlines are left alone.
/// Called from [`crate::document::ParsedDoc::build_with_overrides`] only — not [`super::parse`] —
/// like [`promote_diagram_code_blocks`], so other `parse` consumers keep seeing the paragraph.
///
/// Top-level paragraphs only: inside a container a paragraph of exactly one formula is
/// [`promote_nested_figures`]'s.
pub fn promote_display_math_paragraphs(
    blocks: &mut Vec<Block>,
    real_ranges: &mut Vec<Range<usize>>,
    source: &str,
) -> HashMap<String, DiagramSource> {
    let mut sources = HashMap::new();
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    let mut out_ranges: Vec<Range<usize>> = Vec::with_capacity(real_ranges.len());
    for (block, range) in blocks.drain(..).zip(real_ranges.drain(..)) {
        let Block::Paragraph { inlines, src } = &block else {
            out.push(block);
            out_ranges.push(range);
            continue;
        };
        let Some(math_sources) = collect_display_math_only(inlines) else {
            out.push(block);
            out_ranges.push(range);
            continue;
        };
        // Carve each formula's byte range from the paragraph's source
        // text.  `split_math_ranges` walks the paragraph body locating
        // `$$` delimiter pairs; a failure to locate them (shouldn't
        // happen — pulldown already parsed them) falls back to keeping
        // the paragraph as-is.
        let Some(piece_ranges) = split_math_ranges(source, &range, math_sources.len()) else {
            out.push(block);
            out_ranges.push(range);
            continue;
        };
        for (i, &formula) in math_sources.iter().enumerate() {
            let diagram_source = DiagramSource::Latex(formula.to_owned());
            let url = crate::diagram::synthetic_url(&diagram_source);
            sources.insert(url.clone(), diagram_source);
            out.push(Block::ImageBlock {
                alt: "math".to_string(),
                url,
                src: piece_src_lines(src, source, &range, &piece_ranges[i], formula),
            });
            out_ranges.push(piece_ranges[i].clone());
        }
    }
    *blocks = out;
    *real_ranges = out_ranges;
    sources
}

/// Figures-off counterpart of [`promote_display_math_paragraphs`]: when a display-math-only
/// paragraph holds more than one `$$...$$` formula (pulldown folds stacked formulas into one
/// paragraph), split it into one single-formula `Block::Paragraph` per formula so each renders as
/// its own fenced-style `math` code block — the figures-on block boundaries minus the image.
/// `real_ranges` is rewritten 1:1, each range carved by [`split_math_ranges`].  A single-formula
/// paragraph is left untouched (already one block, painted via [`display_math_block_body`]).
/// Called from [`crate::document::ParsedDoc::build_with_overrides`] only, figures-off branch.
pub fn split_display_math_paragraphs(
    blocks: &mut Vec<Block>,
    real_ranges: &mut Vec<Range<usize>>,
    source: &str,
) {
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    let mut out_ranges: Vec<Range<usize>> = Vec::with_capacity(real_ranges.len());
    for (block, range) in blocks.drain(..).zip(real_ranges.drain(..)) {
        let split = match &block {
            Block::Paragraph { inlines, .. } => collect_display_math_only(inlines)
                .filter(|formulas| formulas.len() >= 2)
                .and_then(|formulas| {
                    split_math_ranges(source, &range, formulas.len())
                        .map(|ranges| (formulas, ranges))
                }),
            _ => None,
        };
        match split {
            Some((formulas, piece_ranges)) => {
                let para_src = block.src().cloned().unwrap_or_default();
                for (i, formula) in formulas.into_iter().enumerate() {
                    let src = piece_src_lines(&para_src, source, &range, &piece_ranges[i], formula);
                    out.push(Block::Paragraph {
                        inlines: vec![Inline::Math {
                            source: formula.to_owned(),
                            display: true,
                        }],
                        src,
                    });
                    out_ranges.push(piece_ranges[i].clone());
                }
            }
            None => {
                out.push(block);
                out_ranges.push(range);
            }
        }
    }
    *blocks = out;
    *real_ranges = out_ranges;
}

/// The [`SrcLines`] of `formula`, carved out of a display-math paragraph: the paragraph's own,
/// cut to the lines `piece` covers and re-anchored at the piece's first line, which is where
/// its new top-level range starts, with [`with_formula_cols`] for the formula's body lines.  A
/// paragraph of stacked formulas has none of its own, since it isn't one ` math ` block.
fn piece_src_lines(
    para: &SrcLines,
    source: &str,
    para_range: &Range<usize>,
    piece: &Range<usize>,
    formula: &str,
) -> SrcLines {
    let lines_between = |from: usize, to: usize| {
        source
            .get(from..to)
            .map_or(0, |s| s.bytes().filter(|&b| b == b'\n').count())
    };
    let offset = lines_between(para_range.start, piece.start);
    let body = source.get(piece.clone()).unwrap_or("");
    let len = body
        .trim_end_matches('\n')
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1;
    let skip = offset.saturating_sub(para.first as usize);
    let cols: Vec<Option<u32>> = para
        .cols()
        .chain(std::iter::repeat(None))
        .skip(skip)
        .take(len)
        .collect();
    let lines = range_lines(source, piece);
    with_formula_cols(
        &SrcLines::new(0, &cols),
        formula_block_body(formula).as_deref(),
        |k| lines.get(k).copied().unwrap_or(""),
    )
}

/// If `inlines` contains only display-math inlines (plus soft/hard breaks
/// and whitespace-only text between them), return each formula's LaTeX
/// source in order.  Returns `None` for mixed paragraphs, lone inline
/// (`$...$`) math, or a paragraph with no display math at all.
///
/// Borrows the formulas: it runs on every paragraph of every reparse, one caller only asks
/// whether the paragraph qualifies, and the others copy each formula exactly once.
fn collect_display_math_only(inlines: &[Inline]) -> Option<Vec<&str>> {
    let mut formulas: Vec<&str> = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Math {
                source,
                display: true,
            } => formulas.push(source),
            Inline::Math { .. } => return None, // lone inline $...$
            Inline::Text(t) if t.trim().is_empty() => {}
            Inline::SoftBreak | Inline::HardBreak => {}
            _ => return None,
        }
    }
    (!formulas.is_empty()).then_some(formulas)
}

/// A figures-off `$$...$$` paragraph stays a `Block::Paragraph` and renders as a fenced-style
/// `math` code block — the source counterpart of the display-math reveal, like a `` ```mermaid ``
/// fence when figures are off.
///
/// Returns the formula body (LaTeX with the delimiter newlines stripped, for
/// `Renderer::render_code_block(Some("math"), body, true, …)`) iff `block` is a paragraph whose
/// only inline is a single **multi-line** `$$\n…\n$$` formula (delimiters on their own lines).
/// `None` for everything else — a mixed paragraph, stacked formulas, inline `$…$`, or a one-line
/// `$$x$$` (no delimiter rows to align the fence against).
///
/// The renderer records that shape's rows 1:1 with the source lines in their `RowOrigin`s, which
/// is what the cursor and the click hit-test read.
pub fn display_math_block_body(block: &Block) -> Option<Cow<'_, str>> {
    let Block::Paragraph { inlines, .. } = block else {
        return None;
    };
    math_block_body(inlines)
}

/// [`display_math_block_body`] of a paragraph holding `inlines`.
pub(crate) fn math_block_body(inlines: &[Inline]) -> Option<Cow<'_, str>> {
    let mut formula: Option<&str> = None;
    for inline in inlines {
        match inline {
            Inline::Math {
                source,
                display: true,
            } if formula.is_none() => formula = Some(source),
            Inline::Math { .. } => return None, // a second formula, or inline $…$
            Inline::Text(t) if t.trim().is_empty() => {}
            Inline::SoftBreak | Inline::HardBreak => {}
            _ => return None,
        }
    }
    formula_block_body(formula?)
}

/// The body of `formula`, one `$$` formula's source, if its `$$` are on lines of their own: the
/// source then reads `\n…\n`, and stripping one newline each side leaves the body whose rendered
/// fence rows line up 1:1 with the source's two `$$` lines.  pulldown-cmark keeps a CRLF file's
/// `\r\n` in the formula; a `\r` is never content.  Borrowed unless there is one to drop: the
/// renderer asks once per math paragraph per render.
fn formula_block_body(formula: &str) -> Option<Cow<'_, str>> {
    let inner = formula
        .strip_prefix('\n')
        .or_else(|| formula.strip_prefix("\r\n"))?;
    let inner = inner
        .strip_suffix("\r\n")
        .or_else(|| inner.strip_suffix('\n'))?;
    Some(if inner.contains('\r') {
        Cow::Owned(inner.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(inner)
    })
}

/// The source lines `range` covers, from the start of its first line, without their `\n`.
fn range_lines<'s>(source: &'s str, range: &Range<usize>) -> Vec<&'s str> {
    let line_start = source
        .get(..range.start)
        .and_then(|before| before.rfind('\n'))
        .map_or(0, |i| i + 1);
    source
        .get(line_start..range.end)
        .unwrap_or("")
        .split('\n')
        .collect()
}

/// The columns of `src`, a paragraph holding one `$$` formula: the opening line's, then, if the
/// paragraph renders as a ` math ` block whose formula is `body` ([`display_math_block_body`]),
/// each body line's: where the line's text starts, so the source line from there is the
/// formula's line.  Every other line is an atomic inline's tail and has none.  `line_text(k)` is
/// the paragraph's `k`th source line.
///
/// pulldown-cmark reports the formula as one atomic span, so the recorder gives its body lines no
/// column, but each renders as a row of its own, and its prefix can be shorter than the opening
/// line's: a lazy continuation line, or `>x` under `> $$`.  The formula is a slice of the source,
/// so each line ends with its formula line; one that didn't (a guard, not a shape the parser
/// produces) would keep none, and the renderer falls back to the opening line's.
pub(crate) fn with_formula_cols<'s>(
    src: &SrcLines,
    body: Option<&str>,
    line_text: impl Fn(usize) -> &'s str,
) -> SrcLines {
    // Body line `i` is the paragraph's line `i + 1`, past the opening `$$`.
    let mut body_lines = body.map(|body| body.split('\n'));
    let cols: Vec<Option<u32>> = src
        .cols()
        .enumerate()
        .map(|(k, col)| {
            if k == 0 {
                return col;
            }
            let text = body_lines.as_mut()?.next()?;
            // `body` is CRLF-normalized already; the source line isn't.
            let raw = line_text(k).trim_end_matches('\r');
            raw.ends_with(text)
                .then(|| to_u32(raw.chars().count() - text.chars().count()))
        })
        .collect();
    SrcLines::new(src.first, &cols)
}

/// Split a display-math paragraph's source into `count` byte ranges, one per `$$...$$` formula.
/// Each range runs from a formula's opening `$$` to just past its closing `$$` (the last extends
/// to the paragraph end); the whitespace *between* formulas is left out of both — `ParsedDoc::build`
/// covers it via `extended_ranges`, and absorbing it here would give the preceding formula an extra
/// reveal row.  `None` when the delimiters cannot be matched (paragraph left as-is).
///
/// Assumes each formula is one `$$...$$` pair with no literal `$$` in its body — true for anything
/// pulldown already parsed as a single `DisplayMath` event; a stray interior `$$` would miscount,
/// which the `None` fallback does not catch, so this pins the invariant.
fn split_math_ranges(source: &str, para: &Range<usize>, count: usize) -> Option<Vec<Range<usize>>> {
    let body = source.get(para.clone())?;
    let mut ranges = Vec::with_capacity(count);
    let mut search_from = 0usize;
    for i in 0..count {
        let open = body[search_from..].find("$$")? + search_from;
        // Closing `$$`: find the next occurrence after the opening.
        let close_rel = body[open + 2..].find("$$")?;
        let close = open + 2 + close_rel;
        // If this is the last formula, the range extends to the end of
        // the paragraph (absorbing trailing soft break / whitespace).
        let end = if i + 1 == count {
            body.len()
        } else {
            close + 2
        };
        ranges.push(para.start + open..para.start + end);
        search_from = close + 2;
    }
    Some(ranges)
}

/// `Some((alt, url))` iff `inlines` is exactly one `Inline::Image` plus optional
/// whitespace-only text and breaks.  Mixed content keeps its placeholder treatment.
fn extract_lone_image(inlines: &[Inline]) -> Option<(String, String)> {
    let mut image: Option<(String, String)> = None;
    for inline in inlines {
        match inline {
            Inline::Image { alt, url } => {
                if image.is_some() {
                    return None;
                }
                image = Some((alt.clone(), url.clone()));
            }
            Inline::Text(t) if t.trim().is_empty() => {}
            Inline::SoftBreak | Inline::HardBreak => {}
            _ => return None,
        }
    }
    image
}

/// Promote comment-only `Block::Html` into `Block::HtmlComment`, at any depth: a comment in a
/// list item, quote or footnote renders nothing, as a top-level one does.  The stored string
/// keeps its delimiters so downstream helpers need no variant-specific path.
pub fn promote_html_comments(blocks: &mut [Block]) {
    for block in blocks.iter_mut() {
        match block {
            Block::Html(body, src) if html_comment::is_comment_only(body) => {
                let body = std::mem::take(body);
                let src = std::mem::take(src);
                *block = Block::HtmlComment(body, src);
            }
            _ => for_each_child_list(block, |children| promote_html_comments(children)),
        }
    }
}

/// Fold a `<!-- tui-columns: [..] -->` comment that directly follows a `Block::Table` into
/// that table's `user_widths`, removing the comment block.  Non-adjacent ones are left
/// intact and render as zero lines.
///
/// Must run AFTER [`promote_html_comments`], which is what creates the `HtmlComment`
/// blocks this consumes.
///
/// `ranges`, when given, is the blocks' 1:1 top-level byte ranges, rewritten to stay 1:1: the
/// table's range takes in the comment's, so the covering-ranges pass has no gap to fill.
///
/// One pass that rebuilds both vectors, not a `Vec::remove` per comment: each removal shifts
/// every block after it, so a document whose every table carries a widths comment (which
/// resizing a column writes) cost tables × blocks moves per reparse.
pub fn attach_trailing_tui_columns_comments(
    blocks: &mut Vec<Block>,
    mut ranges: Option<&mut Vec<Range<usize>>>,
) {
    let old_blocks = std::mem::take(blocks);
    let old_ranges = ranges.as_deref_mut().map(std::mem::take);
    debug_assert!(old_ranges
        .as_ref()
        .is_none_or(|r| r.len() == old_blocks.len()));
    let mut old_ranges = old_ranges.map(Vec::into_iter);
    for block in old_blocks {
        let range = old_ranges.as_mut().and_then(Iterator::next);
        // A table takes one comment, the one directly after it: once its widths are set, a
        // second comment no longer matches and stays a block of its own.
        if let (
            Some(Block::Table {
                user_widths: slot @ None,
                ..
            }),
            Block::HtmlComment(body, _),
        ) = (blocks.last_mut(), &block)
        {
            if let Some(widths) = crate::markdown::table_layout::parse_column_widths_comment(body) {
                *slot = Some(widths);
                if let (Some(table), Some(comment)) =
                    (ranges.as_deref_mut().and_then(|r| r.last_mut()), range)
                {
                    table.end = comment.end;
                }
                continue;
            }
        }
        blocks.push(block);
        if let (Some(out), Some(range)) = (ranges.as_deref_mut(), range) {
            out.push(range);
        }
    }
}

/// [`attach_trailing_tui_columns_comments`] inside containers: a table in a list item, quote or
/// footnote takes its widths from a comment directly after it.  The comment stays, an
/// `HtmlComment` rendering nothing: a container gives every line between its children a blank
/// row (`hidden` excepts only link reference definitions), so removing it would show its line as
/// one.  Runs after the top-level merge, at every depth below it.
pub fn attach_nested_tui_columns_comments(blocks: &mut [Block]) {
    for block in blocks.iter_mut() {
        for_each_child_list(block, |children| {
            for i in 1..children.len() {
                let Block::HtmlComment(body, _) = &children[i] else {
                    continue;
                };
                let Some(widths) = crate::markdown::table_layout::parse_column_widths_comment(body)
                else {
                    continue;
                };
                if let Block::Table { user_widths, .. } = &mut children[i - 1] {
                    user_widths.get_or_insert(widths);
                }
            }
            attach_nested_tui_columns_comments(children);
        });
    }
}

/// Call `f` on each child block list of a container: a quote's or footnote's blocks, each list
/// item's.  A leaf has none.
fn for_each_child_list(block: &mut Block, mut f: impl FnMut(&mut Vec<Block>)) {
    match block {
        Block::BlockQuote { blocks, .. } | Block::FootnoteDefinition { blocks, .. } => f(blocks),
        Block::List { items, .. } => items.iter_mut().for_each(|item| f(&mut item.blocks)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parser::parse_document;

    /// Image blocks in `blocks`, at any depth.
    fn image_blocks(blocks: &[Block]) -> usize {
        let mut count = 0;
        for block in blocks {
            match block {
                Block::ImageBlock { .. } => count += 1,
                Block::BlockQuote { blocks, .. } | Block::FootnoteDefinition { blocks, .. } => {
                    count += image_blocks(blocks)
                }
                Block::List { items, .. } => {
                    count += items.iter().map(|i| image_blocks(&i.blocks)).sum::<usize>()
                }
                _ => {}
            }
        }
        count
    }

    /// The walk `ParsedDoc` runs, gated on the parser's figure offsets, and the full walk.
    fn gated_and_full(src: &str) -> [(Vec<Block>, Vec<String>); 2] {
        let parse = parse_document(src);
        let (ranges, offsets) = (&parse.ranges, &parse.figure_offsets);
        let mut gated = parse.blocks.clone();
        let mut full = parse.blocks.clone();
        let may_hold = |i: usize| holds_figure(&ranges[i], offsets);
        let urls = |sources: HashMap<String, DiagramSource>| {
            let mut urls: Vec<String> = sources.into_keys().collect();
            urls.sort();
            urls
        };
        let gated_urls = urls(promote_nested_figures(&mut gated, may_hold, None, true));
        let full_urls = urls(promote_nested_figures(&mut full, |_| true, None, true));
        [(gated, gated_urls), (full, full_urls)]
    }

    /// Every shape a nested figure arrives in reaches the parser's offsets, so skipping the
    /// containers without one promotes exactly what the full walk does.
    #[test]
    fn figure_offsets_cover_every_nested_figure() {
        let src = "\
- ![tight](a.png)
- second

- ![loose](b.png)

  ![second paragraph](c.png)

  - deeper
    - ![deepest](d.png)

> ![quoted](e.png)
>
> - ![quoted item][ref]

- ```Mermaid
  flowchart TD
  A-->B
  ```
- $$
  x^2
  $$

Text.[^n]

[^n]: ![in a footnote](f.png)

[ref]: g.png
";
        let [gated, full] = gated_and_full(src);
        assert_eq!(gated, full);
        // Not vacuous: every nested figure above promoted.
        assert_eq!(image_blocks(&full.0), 9, "{:#?}", full.0);
        assert_eq!(full.1.len(), 2, "the diagram's and the formula's sources");
    }

    /// The lists benchmark's shape records nothing, so `ParsedDoc` skips the walk.
    #[test]
    fn a_document_without_figures_records_no_offsets() {
        let src = "\
- [ ] task with **bold** text
  - [x] nested completed item
    - deeper item with a [link](https://example.com)
- second item with `code` and $inline$ math

> a quote with ```rust``` text

```rust
fn main() {}
```
";
        assert!(parse_document(src).figure_offsets.is_empty());
    }
}
