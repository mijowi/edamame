pub mod details;
pub mod post_pass;
mod stream;

pub use details::{group_details, resolve_details, TopLevel};

pub use post_pass::{
    attach_nested_tui_columns_comments, attach_trailing_tui_columns_comments,
    display_math_block_body, holds_figure, promote_diagram_code_blocks,
    promote_display_math_paragraphs, promote_html_comments, promote_image_paragraphs,
    promote_nested_figures, reconstruct_broken_display_math, split_display_math_paragraphs, Hold,
};

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, CowStr, Event, MetadataBlockKind, Tag, TagEnd};

use super::ast::{inlines_to_plain, Block, Inline, LineSpan, ListItem, MetadataKind, SrcLines};
use super::footnote_numbers::FootnoteNumbers;
use super::html_comment;
use super::parse_offsets;
use stream::{EventStream, LeafMode};

#[cfg(test)]
thread_local! {
    /// Block parses run on this thread: incremented where [`parse_document`] builds its
    /// `Parser`, so a test can assert one `ParsedDoc::build` is still exactly one pulldown-cmark
    /// pass.  The per-line `InlineColMap` parses and [`parse_raw`] are not the block parse and
    /// don't count.
    pub(crate) static BLOCK_PARSE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Parse a Markdown string into a list of `Block` AST nodes.  `<details>` sections stay raw HTML:
/// only [`crate::document::ParsedDoc`] groups them, since showing one takes the session's
/// open / closed state.
pub fn parse(text: &str) -> Vec<Block> {
    let mut blocks = parse_raw(text);
    // The comment promotion must run first so the merge can find comments by their new
    // variant; keeping the two passes separate is what lets an isolated
    // `<!-- tui-columns -->` outside any table survive as a hidden comment.
    promote_html_comments(&mut blocks);
    attach_trailing_tui_columns_comments(&mut blocks, None);
    attach_nested_tui_columns_comments(&mut blocks);
    promote_image_paragraphs(&mut blocks);
    promote_nested_figures(&mut blocks, |_| true, None, false);
    blocks
}

/// [`parse`] without the trailing-`<!-- tui-columns -->` merge, so callers walking blocks
/// 1:1 against `parse_offsets::top_level_block_ranges` can apply
/// [`attach_trailing_tui_columns_comments`] after their own range-aware mutations.  The
/// editor pipeline uses [`parse_raw_with_ranges`]; this is the ranges-free entry point, which
/// skips draining the events the AST builder leaves unread.
pub fn parse_raw(text: &str) -> Vec<Block> {
    let parser = parse_offsets::DocParser::new(text);
    let mut events = EventStream::new(text, parser.into_offset_iter());
    parse_blocks(&mut events, true)
}

/// [`parse_raw`] plus each block's top-level byte range, in a **single** pulldown-cmark
/// pass: the [`EventStream`]'s [`parse_offsets::RangeTracker`] observes the same events the AST
/// builder consumes, so blocks and ranges are 1:1 by construction.
///
/// The editor pipeline's parse entry point.  Folding the second pass in saved ~18% of the
/// pipeline — see docs/dev/performance.md.  The same pass records every leaf's
/// [`SrcLines`] and every container's span.
pub fn parse_raw_with_ranges(text: &str) -> (Vec<Block>, Vec<Range<usize>>) {
    let parse = parse_document(text);
    (parse.blocks, parse.ranges)
}

/// What the editor pipeline's single pulldown-cmark pass yields: [`parse_raw_with_ranges`]'s
/// blocks and ranges, plus the by-products the pass has anyway.
pub struct DocParse {
    pub blocks: Vec<Block>,
    pub ranges: Vec<Range<usize>>,
    /// Byte offset of every source line's start (`[0] == 0`): the index the stream built to
    /// record positions.
    pub line_starts: Vec<usize>,
    /// The labels of the document's link reference definitions, as pulldown-cmark keys them.
    pub link_labels: Vec<String>,
    /// The numbers GitHub renders the document's footnote references as, for heading slugs.
    pub footnote_numbers: FootnoteNumbers,
    /// The starting byte of every image, `$$` formula and `mermaid` fence, in document order: a
    /// superset of the figures [`promote_nested_figures`] can promote, so `ParsedDoc` walks only
    /// the containers whose range holds one.  Missing one would leave that figure as source, so
    /// every parser path that builds an `Inline::Image`, a display `Inline::Math` or a
    /// `mermaid`-tagged `Block::CodeBlock` notes it.
    pub figure_offsets: Vec<usize>,
}

/// [`parse_raw_with_ranges`] with the rest of [`DocParse`].  `ParsedDoc::build`'s entry point.
pub fn parse_document(text: &str) -> DocParse {
    #[cfg(test)]
    BLOCK_PARSE_COUNT.with(|c| c.set(c.get() + 1));
    let parser = parse_offsets::DocParser::new(text);
    // Definitions are collected by the parser's first pass, before any event is pulled.
    let link_labels = parser
        .reference_definitions()
        .iter()
        .map(|(label, _)| label.to_owned())
        .collect();
    let mut events = EventStream::new(text, parser.into_offset_iter());
    let blocks = parse_blocks(&mut events, true);
    let parts = events.into_parts();
    DocParse {
        blocks,
        ranges: parts.ranges,
        line_starts: parts.line_starts,
        link_labels,
        footnote_numbers: parts.footnote_numbers,
        figure_offsets: parts.figure_offsets,
    }
}

// ─── Block parsing ────────────────────────────────────────────────────────────
//
// Peek-first throughout: inspect `events.peek()`, then `events.next()` to consume.  That
// is what lets tight list items work, where pulldown-cmark emits `Text` directly inside an
// `Item` with no surrounding `Paragraph`.

/// `top_level` anchors each block's relative line numbers at its own first line; nested calls
/// (container children) inherit their top-level block's anchor.
fn parse_blocks<'a, I>(events: &mut EventStream<'a, I>, top_level: bool) -> Vec<Block>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut blocks = Vec::new();
    parse_blocks_into(events, top_level, &mut blocks);
    blocks
}

/// The most containers (quotes, list items, footnote definitions) a block nests in.  Past it, a
/// further container's markers open nothing: its blocks continue the deepest one's, each at its
/// true source position.  Every walk over the AST recurses, so without a bound a short
/// untrusted file (20 000 `>`s) overflows the stack.  No real document comes near it.
pub const MAX_CONTAINER_DEPTH: usize = 64;

/// [`parse_blocks`], appending to `blocks`: a loose list item parses the rest of its blocks
/// straight after its first paragraph, without a second vector to copy them out of.
fn parse_blocks_into<'a, I>(
    events: &mut EventStream<'a, I>,
    top_level: bool,
    blocks: &mut Vec<Block>,
) where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    if top_level {
        parse_blocks_at_depth(events, true, blocks);
    } else {
        events.in_container(|events| parse_blocks_at_depth(events, false, blocks));
    }
}

/// [`parse_blocks_into`] at the stream's current container depth.
fn parse_blocks_at_depth<'a, I>(
    events: &mut EventStream<'a, I>,
    top_level: bool,
    blocks: &mut Vec<Block>,
) where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let flatten = events.depth() >= MAX_CONTAINER_DEPTH;
    // Containers opened past the limit, whose `End`s are still to come.
    let mut flattened = 0usize;
    loop {
        if top_level {
            events.set_base();
        }
        match events.peek() {
            Some(Event::End(_)) if flattened > 0 => {
                events.next();
                flattened -= 1;
            }
            Some(Event::Start(
                Tag::BlockQuote(_) | Tag::List(_) | Tag::Item | Tag::FootnoteDefinition(_),
            )) if flatten => {
                events.next();
                flattened += 1;
            }
            None | Some(Event::End(_)) => break,

            Some(Event::Start(Tag::Paragraph)) => {
                if let Some(b) = parse_paragraph_block(events) {
                    blocks.push(b);
                }
            }
            Some(Event::Start(Tag::Heading { .. })) => match parse_heading_block(events) {
                Some(b) => blocks.push(b),
                None => break,
            },
            Some(Event::Start(Tag::BlockQuote(_))) => {
                blocks.push(parse_blockquote_block(events));
            }
            Some(Event::Start(Tag::CodeBlock(_))) => {
                blocks.push(parse_code_block(events));
            }
            Some(Event::Start(Tag::List(_))) => {
                blocks.push(parse_list_block(events));
            }
            Some(Event::Start(Tag::Table(_))) => {
                blocks.push(parse_table_block(events));
            }
            Some(Event::Rule) => {
                events.begin_leaf(None, LeafMode::Verbatim);
                events.next();
                blocks.push(Block::HorizontalRule {
                    src: events.end_leaf(),
                });
            }
            Some(Event::Start(Tag::HtmlBlock)) => {
                blocks.push(parse_html_block(events));
            }
            Some(Event::Html(_)) => {
                events.begin_leaf(None, LeafMode::Verbatim);
                if let Some(Event::Html(html)) = events.next() {
                    blocks.push(Block::Html(html.into_string(), events.end_leaf()));
                } else {
                    events.end_leaf();
                }
            }
            Some(Event::Start(Tag::FootnoteDefinition(_))) => {
                blocks.push(parse_footnote_definition_block(events));
            }
            Some(Event::Start(Tag::MetadataBlock(_))) => {
                blocks.push(parse_metadata_block(events));
            }

            // Tight lists emit inline content directly inside Item, no Paragraph wrapper.
            Some(Event::Text(_))
            | Some(Event::Code(_))
            | Some(Event::InlineMath(_))
            | Some(Event::DisplayMath(_))
            | Some(Event::InlineHtml(_))
            | Some(Event::FootnoteReference(_))
            | Some(Event::SoftBreak)
            | Some(Event::HardBreak)
            | Some(Event::Start(Tag::Emphasis))
            | Some(Event::Start(Tag::Strong))
            | Some(Event::Start(Tag::Strikethrough))
            | Some(Event::Start(Tag::Link { .. }))
            | Some(Event::Start(Tag::Image { .. })) => {
                events.begin_leaf(None, LeafMode::Prose);
                let inlines = parse_inlines(events);
                let src = events.end_leaf();
                if !inlines.is_empty() {
                    blocks.push(paragraph(events, inlines, src));
                }
            }

            _ => {
                events.next();
            }
        }
    }
}

/// Consume `Start(Paragraph) … End(Paragraph)`.  An empty paragraph collapses to `None`
/// so `parse_blocks` doesn't push a noise entry.
fn parse_paragraph_block<'a, I>(events: &mut EventStream<'a, I>) -> Option<Block>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    events.next();
    events.begin_leaf(Some(events.last_range()), LeafMode::Prose);
    let inlines = parse_inlines(events);
    let src = events.end_leaf();
    consume_end(events);
    if inlines.is_empty() {
        None
    } else {
        Some(paragraph(events, inlines, src))
    }
}

/// A paragraph of `inlines`.  One that renders as a ` math ` block takes its formula's body
/// columns from the source ([`EventStream::with_formula_cols`]).
fn paragraph<'a, I>(events: &EventStream<'a, I>, inlines: Vec<Inline>, src: SrcLines) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let src = match post_pass::math_block_body(&inlines) {
        Some(body) => events.with_formula_cols(&src, &body),
        None => src,
    };
    Block::Paragraph { inlines, src }
}

/// Consume `Start(Heading { .. }) … End(Heading)`.  `None` only if the peeked event was
/// not in fact a heading — defensive against a malformed event stream.
fn parse_heading_block<'a, I>(events: &mut EventStream<'a, I>) -> Option<Block>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let level = match events.next()? {
        Event::Start(Tag::Heading { level, .. }) => level,
        _ => return None,
    };
    events.begin_leaf(Some(events.last_range()), LeafMode::Prose);
    let inlines = parse_inlines(events);
    let src = events.end_leaf();
    consume_end(events);
    Some(Block::Heading {
        level,
        inlines,
        src,
    })
}

fn parse_blockquote_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    events.next();
    let start = events.open_container();
    let inner = parse_blocks(events, false);
    consume_end(events);
    // A bare `>` before or after the children is the quote's own line, so its range counts.
    let span = events.container_span(&start, children_end(&inner), true);
    let hidden = hidden_lines(events, &inner, Some(&span));
    Block::BlockQuote {
        blocks: inner,
        span,
        hidden,
    }
}

/// Consume a footnote definition, parsing its body as a nested block sequence.
fn parse_footnote_definition_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let label = match events.next() {
        Some(Event::Start(Tag::FootnoteDefinition(l))) => l.into_string(),
        _ => String::new(),
    };
    let start = events.open_container();
    let inner = parse_blocks(events, false);
    consume_end(events);
    let span = events.container_span(&start, children_end(&inner), false);
    let hidden = hidden_lines(events, &inner, None);
    Block::FootnoteDefinition {
        label,
        blocks: inner,
        span,
        hidden,
    }
}

/// Consume a metadata block.  The body arrives as plain `Event::Text` (no inline parsing
/// inside), so `content` is the frontmatter verbatim, minus the two delimiter lines that
/// the events' *ranges* — but not their payloads — cover.
fn parse_metadata_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let kind = match events.next() {
        Some(Event::Start(Tag::MetadataBlock(MetadataBlockKind::PlusesStyle))) => {
            MetadataKind::Toml
        }
        // YAML is the flavor `---` opens.
        _ => MetadataKind::Yaml,
    };
    events.begin_leaf(Some(events.last_range()), LeafMode::Verbatim);
    let (content, src) = collect_text_until_end(events);
    Block::MetadataBlock { kind, content, src }
}

fn parse_code_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let (language, fenced) = match events.next() {
        Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))) => {
            let s = lang.as_ref().trim().to_owned();
            if post_pass::is_mermaid_tag(&s) {
                events.note_figure();
            }
            (if s.is_empty() { None } else { Some(s) }, true)
        }
        Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Indented))) => (None, false),
        _ => (None, false),
    };
    events.begin_leaf(Some(events.last_range()), LeafMode::Verbatim);
    let (content, src) = collect_text_until_end(events);
    Block::CodeBlock {
        language,
        content,
        fenced,
        src,
    }
}

fn parse_list_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let start = match events.next() {
        Some(Event::Start(Tag::List(s))) => s,
        _ => None,
    };
    let start_range = events.open_container();
    let items = parse_list_items(events);
    consume_end(events);
    let items_end = items.iter().map(|item| item.span.end).max();
    let span = events.container_span(&start_range, items_end, false);
    Block::List {
        ordered: start.is_some(),
        start,
        items,
        span,
    }
}

fn parse_table_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    events.next();
    events.begin_leaf(Some(events.last_range()), LeafMode::Table);
    let (headers, rows, col_count) = parse_table(events);
    let src = events.end_leaf();
    consume_end(events);
    Block::Table {
        col_count,
        headers,
        rows,
        user_widths: None,
        src,
    }
}

/// Consume the `Start(HtmlBlock)` / `End(HtmlBlock)` wrapper pulldown-cmark 0.11+ puts
/// around `Html(...)` events, so the outer loop's `End(_) => break` doesn't swallow every
/// block after an HTML block.
fn parse_html_block<'a, I>(events: &mut EventStream<'a, I>) -> Block
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    events.next();
    events.begin_leaf(Some(events.last_range()), LeafMode::Verbatim);
    let mut body = String::new();
    loop {
        match events.peek() {
            None => break,
            Some(Event::End(TagEnd::HtmlBlock)) => {
                events.next();
                break;
            }
            _ => match events.next() {
                Some(Event::Html(h)) => body.push_str(&h),
                Some(Event::Text(t)) => body.push_str(&t),
                Some(_) | None => {}
            },
        }
    }
    Block::Html(body, events.end_leaf())
}

/// The last line any of `blocks` covers, end exclusive; `None` for no blocks.
fn children_end(blocks: &[Block]) -> Option<u32> {
    blocks.iter().map(|b| b.span().end).max()
}

/// The lines between consecutive `blocks` that none covers and that aren't blank (bare, inside a
/// quote): link reference definitions, which render nothing where every other gap line renders
/// a blank row.  With `outer` (a blockquote's span), the lines before the first block and after
/// the last count too.
fn hidden_lines<'a, I>(
    events: &EventStream<'a, I>,
    blocks: &[Block],
    outer: Option<&LineSpan>,
) -> Vec<u32>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut hidden = Vec::new();
    let mut next_line = outer.map(|span| span.start);
    // The empty range at `outer`'s end closes the gap after the last block.
    let trailing = outer.map(|span| span.end..span.end);
    for span in blocks.iter().map(Block::span).chain(trailing) {
        if let Some(line) = next_line {
            hidden.extend((line..span.start).filter(|&line| !events.is_bare_line(line)));
        }
        next_line = Some(next_line.map_or(span.end, |line| line.max(span.end)));
    }
    hidden
}

// ─── List parsing ─────────────────────────────────────────────────────────────

fn parse_list_items<'a, I>(events: &mut EventStream<'a, I>) -> Vec<ListItem>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut items = Vec::new();

    loop {
        match events.peek() {
            None | Some(Event::End(_)) => break,
            Some(Event::Start(Tag::Item)) => {
                events.next(); // consume Start(Item)
                let item_range = events.open_container();

                // A loose list wraps the marker in a Paragraph, a tight one doesn't.  In
                // the loose case the `Start(Paragraph)` is consumed speculatively, since
                // `parse_inlines` can't handle a dangling `End(Paragraph)`.
                let mut task: Option<bool> = None;
                if let Some(Event::TaskListMarker(_)) = events.peek() {
                    if let Some(Event::TaskListMarker(checked)) = events.next() {
                        task = Some(checked);
                    }
                }
                let mut paragraph_range: Option<Range<usize>> = None;
                if task.is_none() && matches!(events.peek(), Some(Event::Start(Tag::Paragraph))) {
                    events.next(); // consume Start(Paragraph)
                    paragraph_range = Some(events.last_range());
                    if let Some(Event::TaskListMarker(_)) = events.peek() {
                        if let Some(Event::TaskListMarker(checked)) = events.next() {
                            task = Some(checked);
                        }
                    }
                }

                let mut blocks: Vec<Block> = Vec::new();
                if let Some(range) = paragraph_range {
                    // Close the paragraph we opened, then let `parse_blocks` take the
                    // rest of the item (nested lists, further paragraphs).  The leaf opens
                    // past the task marker, which is the item's chrome, not its content.
                    events.begin_leaf(Some(range), LeafMode::Prose);
                    let inlines = parse_inlines(events);
                    let src = events.end_leaf();
                    consume_end(events); // End(Paragraph)
                    if !inlines.is_empty() {
                        blocks.push(paragraph(events, inlines, src));
                    }
                    parse_blocks_into(events, false, &mut blocks);
                } else {
                    blocks = parse_blocks(events, false);
                }
                consume_end(events); // End(Item)
                let span = events.container_span(&item_range, children_end(&blocks), false);
                let hidden = hidden_lines(events, &blocks, None);
                items.push(ListItem {
                    blocks,
                    task,
                    span,
                    hidden,
                });
            }
            _ => {
                events.next(); // skip unexpected events
            }
        }
    }

    items
}

// ─── Table parsing ────────────────────────────────────────────────────────────

/// Output of [`parse_table`]: `(headers, rows, col_count)` where each
/// header / row cell is a `Vec<Inline>`.
type ParsedTable = (Vec<Vec<Inline>>, Vec<Vec<Vec<Inline>>>, usize);

fn parse_table<'a, I>(events: &mut EventStream<'a, I>) -> ParsedTable
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut headers: Vec<Vec<Inline>> = Vec::new();
    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    let mut col_count = 0;

    loop {
        match events.peek() {
            None | Some(Event::End(TagEnd::Table)) => break,
            Some(Event::Start(Tag::TableHead)) => {
                events.next();
                headers = parse_table_row(events, 0);
                col_count = headers.len();
                consume_end(events); // End(TableHead)
            }
            Some(Event::Start(Tag::TableRow)) => {
                events.next();
                let row = parse_table_row(events, col_count);
                consume_end(events); // End(TableRow)
                rows.push(row);
            }
            _ => {
                events.next();
            }
        }
    }

    (headers, rows, col_count)
}

/// One row's cells; `col_count` (the header's, or 0 before it is known) sizes the vector.
fn parse_table_row<'a, I>(events: &mut EventStream<'a, I>, col_count: usize) -> Vec<Vec<Inline>>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut cells = Vec::with_capacity(col_count);

    loop {
        match events.peek() {
            None | Some(Event::End(TagEnd::TableHead)) | Some(Event::End(TagEnd::TableRow)) => {
                break
            }
            Some(Event::Start(Tag::TableCell)) => {
                events.next();
                let inlines = parse_inlines(events);
                consume_end(events); // End(TableCell)
                cells.push(inlines);
            }
            _ => {
                events.next();
            }
        }
    }

    cells
}
// ─── Highlight post-processing ────────────────────────────────────────────────

/// Push a text run's `Inline`s onto `out`, detecting `==highlight==` spans — pulldown-cmark
/// has no native support for them, so each [`TextRun`] is post-processed here.
///
/// Runs once per text run of every reparse, so the common case — no `=` at all — is one
/// `memchr` and a move of the run's own buffer, with no searcher set up and nothing copied.
fn push_text_with_highlights(text: CowStr<'_>, out: &mut Vec<Inline>) {
    if memchr::memchr(b'=', text.as_bytes()).is_none() {
        if !text.is_empty() {
            out.push(Inline::Text(text.into_string()));
        }
        return;
    }

    let finder = memchr::memmem::Finder::new("==");
    let mut rest: &str = &text;
    while let Some(start) = finder.find(rest.as_bytes()) {
        let after_open = &rest[start + 2..];
        // An unclosed marker: the rest is plain text.
        let Some(rel_end) = finder.find(after_open.as_bytes()) else {
            break;
        };
        if start > 0 {
            out.push(Inline::Text(rest[..start].to_owned()));
        }
        let inner = &after_open[..rel_end];
        out.push(Inline::Highlight(vec![Inline::Text(inner.to_owned())]));
        rest = &after_open[rel_end + 2..];
    }

    if !rest.is_empty() {
        out.push(Inline::Text(rest.to_owned()));
    }
}

/// Consecutive `Text` events joined across smart punctuation, so the `==highlight==` scan sees
/// the text as written: pulldown-cmark ends a text event at every quote, apostrophe, dash and
/// ellipsis it substitutes (`it's` arrives as `it`, `’`, `s`), and scanning the pieces apart
/// missed a highlight with one inside it (`==it's==`).
///
/// A piece joins only where a substituted glyph sits at the seam and the two are contiguous in
/// the source.  Every other split stays one: an escape or entity (a gap in the ranges, or a raw
/// form unlike its text) must not help form a `==` marker, and a run takes at most one plain
/// piece past a glyph, so it never reaches past a split bracket into a footnote label (`^1`)
/// and so never across a reference the other side sees as one event.  The parser and
/// [`InlineColMap`](crate::markdown::InlineColMap) both cut runs through [`feed`](Self::feed),
/// so the highlights one renders are the ones the other maps.
pub(crate) struct TextRun<'a> {
    /// The run's first piece, until a second joins it and `joined` takes over.
    first: CowStr<'a>,
    /// The joined pieces, grown in place so a long run's joins stay amortized.
    joined: Option<String>,
    pub range: Range<usize>,
    /// Whether the run's last piece is a substituted glyph, or it ended on plain text.
    glyph_last: bool,
    /// Whether the run can take another piece: its pieces are verbatim source or glyphs.
    open: bool,
}

impl<'a> TextRun<'a> {
    /// Feed the next `Text` piece, `text` read from `raw` at `range`, to the run in `slot`.  It
    /// joins that run if it can; otherwise it starts a new one and the finished run is returned
    /// for the caller to flush.  Any other event ends the run: the caller `take`s the slot.
    pub fn feed(
        slot: &mut Option<Self>,
        text: CowStr<'a>,
        range: Range<usize>,
        raw: &str,
    ) -> Option<Self> {
        if let Some(run) = slot {
            if run.extend(&text, range.clone(), raw) {
                return None;
            }
        }
        slot.replace(Self::new(text, range, raw))
    }

    /// The run's text.
    pub fn text(&self) -> &str {
        self.joined.as_deref().unwrap_or(&self.first)
    }

    /// The run's text, owned.
    pub fn into_text(self) -> CowStr<'a> {
        self.joined.map_or(self.first, CowStr::from)
    }

    fn new(text: CowStr<'a>, range: Range<usize>, raw: &str) -> Self {
        let glyph_last = is_smart_punct(&text, raw);
        let open = glyph_last || raw == &*text;
        Self {
            first: text,
            joined: None,
            range,
            glyph_last,
            open,
        }
    }

    /// Append the next piece if it joins the run; `false` leaves the run unchanged.
    fn extend(&mut self, text: &str, range: Range<usize>, raw: &str) -> bool {
        let glyph = is_smart_punct(text, raw);
        let joins = self.open
            && (glyph || raw == text)
            && (glyph || self.glyph_last)
            && self.range.end == range.start;
        if joins {
            self.joined
                .get_or_insert_with(|| self.first.to_string())
                .push_str(text);
            self.range.end = range.end;
            self.glyph_last = glyph;
        }
        joins
    }
}

/// Whether `text` is the glyph `ENABLE_SMART_PUNCTUATION` substitutes for `raw`.  A run of four
/// or more hyphens arrives as one piece of several dashes (`----` → `––`, `-----` → `—–`).
fn is_smart_punct(text: &str, raw: &str) -> bool {
    matches!(
        (text, raw),
        ("‘" | "’", "'") | ("“" | "”", "\"") | ("…", "...")
    ) || (raw.len() >= 2
        && raw.bytes().all(|b| b == b'-')
        && text.chars().all(|c| matches!(c, '–' | '—')))
}

// ─── Inline parsing ───────────────────────────────────────────────────────────

fn parse_inlines<'a, I>(events: &mut EventStream<'a, I>) -> Vec<Inline>
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut inlines = Vec::new();
    // The text run being gathered for the `==highlight==` scan; see [`TextRun`].
    let mut text: Option<TextRun<'a>> = None;

    loop {
        match events.peek() {
            None | Some(Event::End(_)) | Some(Event::Rule) => break,
            // Stop at every block start, not an allowlist of them: a tight item's text has no
            // `Paragraph` wrapper, so a block that follows it (an HTML block, a table) arrives
            // here, and folding it in mismatches every `End` after it.
            Some(Event::Start(tag)) if !is_inline_tag(tag) => break,
            _ => {}
        }

        let event = match events.next() {
            Some(e) => e,
            None => break,
        };

        if !matches!(event, Event::Text(_)) {
            if let Some(run) = text.take() {
                push_text_with_highlights(run.into_text(), &mut inlines);
            }
        }

        match event {
            Event::Text(piece) => {
                let (range, raw) = (events.last_range(), events.last_text());
                if let Some(run) = TextRun::feed(&mut text, piece, range, raw) {
                    push_text_with_highlights(run.into_text(), &mut inlines);
                }
            }
            Event::Code(code) => inlines.push(Inline::Code(code.into_string())),
            Event::SoftBreak => inlines.push(Inline::SoftBreak),
            Event::HardBreak => inlines.push(Inline::HardBreak),
            // 0.11+ reports inline HTML as `InlineHtml`; both are matched so a raw-HTML
            // event reported inside a paragraph is handled identically.
            Event::Html(html) | Event::InlineHtml(html) => {
                let s = html.into_string();
                // A balanced comment renders as zero spans; anything else renders as
                // text so the source is still visible.
                if html_comment::is_comment_only(&s) {
                    inlines.push(Inline::HtmlComment(s));
                } else {
                    inlines.push(Inline::Html(s));
                }
            }

            Event::Start(Tag::Emphasis) => {
                let inner = parse_inlines(events);
                consume_end(events);
                inlines.push(Inline::Italic(inner));
            }
            Event::Start(Tag::Strong) => {
                let inner = parse_inlines(events);
                consume_end(events);
                inlines.push(Inline::Bold(inner));
            }
            Event::Start(Tag::Strikethrough) => {
                let inner = parse_inlines(events);
                consume_end(events);
                inlines.push(Inline::Strikethrough(inner));
            }

            Event::Start(Tag::Link {
                dest_url, title, ..
            }) => {
                let text = parse_inlines(events);
                consume_end(events);
                let title_str = title.as_ref().to_owned();
                inlines.push(Inline::Link {
                    text,
                    url: dest_url.into_string(),
                    title: if title_str.is_empty() {
                        None
                    } else {
                        Some(title_str)
                    },
                });
            }

            Event::Start(Tag::Image { dest_url, .. }) => {
                events.note_figure();
                let alt_inlines = parse_inlines(events);
                consume_end(events);
                let alt = inlines_to_plain(&alt_inlines);
                inlines.push(Inline::Image {
                    alt,
                    url: dest_url.into_string(),
                });
            }

            // Emitted only when a matching definition exists.  The raw label is kept
            // verbatim — no display renumbering.
            Event::FootnoteReference(label) => {
                inlines.push(Inline::FootnoteReference {
                    label: label.into_string(),
                });
            }

            // Math — `$...$` inline and `$$...$$` display, LaTeX source kept verbatim.  Requires
            // `ENABLE_MATH` in the shared parse options (`parse_offsets::BASE_OPTIONS`).
            Event::InlineMath(source) => {
                inlines.push(Inline::Math {
                    source: source.into_string(),
                    display: false,
                });
            }
            Event::DisplayMath(source) => {
                events.note_figure();
                inlines.push(Inline::Math {
                    source: source.into_string(),
                    display: true,
                });
            }
            // A list item's paragraph takes its task box before its text is parsed, so one
            // reaching here opens something else: pulldown-cmark reports it inside a setext
            // heading that opens the item.  GFM has a box only at the start of a paragraph, so
            // it stays the heading's literal text.
            Event::TaskListMarker(_) => {
                inlines.push(Inline::Text(format!("{} ", events.last_text())))
            }

            _ => {}
        }
    }

    if let Some(run) = text {
        push_text_with_highlights(run.into_text(), &mut inlines);
    }
    inlines
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Whether `tag` opens inline content — the only starts [`parse_inlines`] consumes.
fn is_inline_tag(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. }
    )
}

/// Consume one `Event::End(_)` if it is next in the stream.
fn consume_end<'a, I>(events: &mut EventStream<'a, I>)
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    if matches!(events.peek(), Some(Event::End(_))) {
        events.next();
    }
}

/// Collect `Event::Text` content until the next `Event::End`, consuming that `End`, and close
/// the leaf the caller opened.
fn collect_text_until_end<'a, I>(events: &mut EventStream<'a, I>) -> (String, SrcLines)
where
    I: Iterator<Item = (Event<'a>, Range<usize>)>,
{
    let mut text = String::new();
    loop {
        match events.peek() {
            None | Some(Event::End(_)) => break,
            _ => {}
        }
        if let Some(Event::Text(t)) = events.next() {
            text.push_str(&t);
        }
    }
    let src = events.end_leaf();
    consume_end(events);
    (text, src)
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::ast::{Block, Inline};
    use pulldown_cmark::HeadingLevel;

    fn src_lines(first: u32, content_col: &[Option<u32>]) -> SrcLines {
        SrcLines::new(first, content_col)
    }

    fn paragraph_inlines(src: &str) -> Vec<Inline> {
        match parse(src).into_iter().next() {
            Some(Block::Paragraph { inlines, .. }) => inlines,
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    /// Smart punctuation splits pulldown-cmark's text events, but not a highlight: the pieces
    /// join across each substituted glyph before the `==` scan.
    #[test]
    fn highlight_spans_smart_punctuation() {
        let highlight = |s: &str| Inline::Highlight(vec![Inline::Text(s.into())]);
        assert_eq!(
            paragraph_inlines("==it's== x"),
            [highlight("it’s"), Inline::Text(" x".into())]
        );
        assert_eq!(
            paragraph_inlines("a ==\"q\" -- wait...== b"),
            [
                Inline::Text("a ".into()),
                highlight("“q” – wait…"),
                Inline::Text(" b".into()),
            ]
        );
        // Four or more hyphens arrive as one piece of several dashes.
        assert_eq!(
            paragraph_inlines("==a ---- b== ==c ----- d=="),
            [
                highlight("a –– b"),
                Inline::Text(" ".into()),
                highlight("c —– d"),
            ]
        );
        // Plain prose with smart punctuation is one text node, not one per piece.
        assert_eq!(
            paragraph_inlines("it's \"so\" -- ok"),
            [Inline::Text("it’s “so” – ok".into())]
        );
    }

    /// Only a glyph joins pieces: an escaped `=` (a gap in the ranges) and pulldown's split
    /// brackets still end a run, as an entity (even between glyphs) and an inline tag do.
    #[test]
    fn text_runs_join_only_across_smart_punctuation() {
        assert_eq!(
            paragraph_inlines("==it's *x*=="),
            [
                Inline::Text("==it’s ".into()),
                Inline::Italic(vec![Inline::Text("x".into())]),
                Inline::Text("==".into()),
            ]
        );
        assert_eq!(
            paragraph_inlines("==x [y] z=="),
            [
                Inline::Text("==x ".into()),
                Inline::Text("[".into()),
                Inline::Text("y".into()),
                Inline::Text("]".into()),
                Inline::Text(" z==".into()),
            ]
        );
        assert_eq!(
            paragraph_inlines("==a&#61;= b=="),
            [
                Inline::Text("==a".into()),
                Inline::Text("=".into()),
                Inline::Text("= b==".into()),
            ]
        );
        // An entity between two glyphs ends the run, though both its seams are glyphs.
        assert_eq!(
            paragraph_inlines("==a'&amp;'b=="),
            [
                Inline::Text("==a’".into()),
                Inline::Text("&".into()),
                Inline::Text("’b==".into()),
            ]
        );
    }

    /// The merged parse must produce exactly what the two-pass pairing produced.
    #[test]
    fn merged_parse_matches_two_pass_parse() {
        let src = "# Title\n\nA paragraph with **bold**.\n\n- item one\n- item two\n\n\
                   ```rust\nfn x() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
                   > quoted\n\n---\n\nRef.[^1]\n\n[^1]: A note.\n\n<!-- a comment -->\n";
        let (blocks, ranges) = parse_raw_with_ranges(src);
        assert_eq!(blocks, parse_raw(src));
        assert_eq!(ranges, parse_offsets::top_level_block_ranges(src));
        assert_eq!(blocks.len(), ranges.len(), "blocks↔ranges must stay 1:1");
    }

    #[test]
    fn parse_heading() {
        let blocks = parse("# Hello\n");
        assert_eq!(
            blocks,
            vec![Block::Heading {
                level: HeadingLevel::H1,
                inlines: vec![Inline::Text("Hello".into())],
                src: src_lines(0, &[Some(2)]),
            }]
        );
    }

    #[test]
    fn setext_h2_is_heading_not_rule() {
        let blocks = parse("H2 text\n---\n");
        eprintln!("setext H2 blocks: {:?}", blocks);
        assert!(
            matches!(
                &blocks[0],
                Block::Heading {
                    level: HeadingLevel::H2,
                    ..
                }
            ),
            "expected H2 heading, got: {:?}",
            blocks
        );
    }

    #[test]
    fn parse_paragraph() {
        let blocks = parse("Hello world\n");
        assert!(matches!(&blocks[0], Block::Paragraph { inlines, .. } if !inlines.is_empty()));
    }

    /// A `$$...$$` math block standing alone in a paragraph must parse as a
    /// single `Inline::Math { display: true }` so the post-pass can promote
    /// it to a block-level rendered image (see docs/dev design, phase 1).
    /// Requires `Options::ENABLE_MATH` in the shared parse options.
    #[test]
    fn parse_display_math_paragraph() {
        let blocks = parse("$$\nx^2 + y^2 = z^2\n$$\n");
        assert_eq!(
            blocks,
            vec![Block::Paragraph {
                inlines: vec![Inline::Math {
                    source: "\nx^2 + y^2 = z^2\n".into(),
                    display: true,
                }],
                // The formula's later lines continue the one math span begun on line 0, but its
                // body line is a row of the ` math ` block it renders as, with its own column.
                src: src_lines(0, &[Some(0), Some(0), None]),
            }],
            "a paragraph holding only $$...$$ should parse as one display-math inline"
        );
    }

    /// A formula line behind a shorter prefix than its `$$` line's starts at its own column:
    /// `>x` under `> $$`, and a lazy continuation line, which has no prefix at all.
    #[test]
    fn a_math_blocks_body_lines_record_their_own_columns() {
        let cols = |src: &str| match &parse(src)[0] {
            Block::BlockQuote { blocks, .. } => blocks[0].src().unwrap().cols().collect::<Vec<_>>(),
            other => panic!("expected a quote: {other:?}"),
        };
        assert_eq!(
            cols("> $$\n>x^2\n> y\n> $$\n"),
            [Some(2), Some(1), Some(2), None]
        );
        assert_eq!(cols("> $$\nx^2\n> $$\n"), [Some(2), Some(0), None]);
        // A paragraph that isn't a ` math ` block keeps its formula's tail without one.
        assert_eq!(cols("> a $$\n>x^2\n> $$\n"), [Some(2), None, None]);
    }

    /// A source line that doesn't end with its formula line records no column, rather than one
    /// that would show the wrong text; the renderer then falls back to the `$$` line's.
    #[test]
    fn a_formula_line_the_source_line_doesnt_end_with_records_no_column() {
        let src = src_lines(0, &[Some(2), None, None, None]);
        let lines = ["> $$", ">  x  ", "> y", "> $$"];
        let got = post_pass::with_formula_cols(&src, Some("x\ny"), |k| lines[k]);
        assert_eq!(got, src_lines(0, &[Some(2), None, Some(2), None]));
    }

    #[test]
    fn parse_bold_and_italic() {
        let blocks = parse("**bold** and *italic*\n");
        if let Block::Paragraph { inlines, .. } = &blocks[0] {
            assert!(inlines.iter().any(|i| matches!(i, Inline::Bold(_))));
            assert!(inlines.iter().any(|i| matches!(i, Inline::Italic(_))));
        } else {
            panic!("Expected paragraph");
        }
    }

    #[test]
    fn parse_code_span() {
        let blocks = parse("`code`\n");
        if let Block::Paragraph { inlines, .. } = &blocks[0] {
            assert!(inlines.iter().any(|i| matches!(i, Inline::Code(_))));
        } else {
            panic!("Expected paragraph");
        }
    }

    #[test]
    fn parse_fenced_code_block() {
        let blocks = parse("```rust\nfn main() {}\n```\n");
        assert!(matches!(
            &blocks[0],
            Block::CodeBlock { language: Some(lang), .. } if lang == "rust"
        ));
    }

    #[test]
    fn parse_horizontal_rule() {
        let blocks = parse("---\n");
        assert!(blocks
            .iter()
            .any(|b| matches!(b, Block::HorizontalRule { .. })));
    }

    #[test]
    fn parse_tight_unordered_list() {
        let blocks = parse("- one\n- two\n");
        match &blocks[0] {
            Block::List { ordered, items, .. } => {
                assert!(!ordered);
                assert_eq!(items.len(), 2);
            }
            other => panic!("Expected List, got: {:?}", other),
        }
    }

    /// A block that follows a tight item's text has no `Paragraph` between them, so
    /// `parse_inlines` must stop at it.  Folding it into the item's inlines mismatched every
    /// `End` after it and dropped the rest of the document (#66).
    #[test]
    fn block_after_tight_item_text_keeps_later_blocks() {
        for src in [
            "- a\n  <div>\n\nafter\n",
            "- a\n  <div>\n  x\n  </div>\n\nafter\n",
            "- a\n  | t |\n  |---|\n\nafter\n",
        ] {
            let (blocks, ranges) = parse_raw_with_ranges(src);
            assert_eq!(blocks.len(), 2, "{src:?}: {blocks:?}");
            assert_eq!(blocks.len(), ranges.len(), "{src:?}: blocks and ranges 1:1");
            assert!(
                matches!(&blocks[1], Block::Paragraph { inlines, .. }
                    if inlines == &[Inline::Text("after".into())]),
                "{src:?}: {blocks:?}"
            );
            let Block::List { items, .. } = &blocks[0] else {
                panic!("{src:?}: expected a list, got {blocks:?}");
            };
            assert_eq!(items.len(), 1);
            assert!(
                matches!(&items[0].blocks[0], Block::Paragraph { inlines, .. }
                    if inlines == &[Inline::Text("a".into())]),
                "{src:?}: the item's text must not absorb the block: {items:?}"
            );
            assert_eq!(items[0].blocks.len(), 2, "{src:?}: {items:?}");
        }
    }

    #[test]
    fn parse_ordered_list() {
        let blocks = parse("1. first\n2. second\n");
        assert!(matches!(&blocks[0], Block::List { ordered: true, items, .. } if items.len() == 2));
    }

    #[test]
    fn parse_blockquote() {
        let blocks = parse("> quoted\n");
        assert!(matches!(&blocks[0], Block::BlockQuote { .. }));
    }

    #[test]
    fn table_picks_up_trailing_tui_columns_comment() {
        let src = "| a | b |\n|---|---|\n| 1 | 2 |\n<!-- tui-columns: [10, 20] -->\n";
        let blocks = parse(src);
        assert_eq!(blocks.len(), 1, "expected one block, got: {blocks:?}");
        match &blocks[0] {
            Block::Table {
                user_widths: Some(w),
                ..
            } => assert_eq!(w, &vec![Some(10), Some(20)]),
            other => panic!("expected Table with user_widths, got: {other:?}"),
        }
    }

    #[test]
    fn content_after_tui_columns_comment_is_preserved() {
        // Regression: pulldown-cmark 0.11+ wraps HTML blocks in
        // Start/End(HtmlBlock).  Without explicit handling in `parse_blocks`,
        // the End(HtmlBlock) event terminates the top-level block loop and
        // every paragraph after an HTML block vanishes.
        let src =
            "| a | b |\n|---|---|\n| 1 | 2 |\n<!-- tui-columns: [10, 20] -->\n\nContent below\n";
        let blocks = parse(src);
        assert_eq!(
            blocks.len(),
            2,
            "expected Table + Paragraph, got: {blocks:?}"
        );
        assert!(matches!(
            &blocks[0],
            Block::Table {
                user_widths: Some(_),
                ..
            }
        ));
        assert!(matches!(&blocks[1], Block::Paragraph { .. }));
    }

    #[test]
    fn table_without_tui_columns_has_none_widths() {
        let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let blocks = parse(src);
        match &blocks[0] {
            Block::Table { user_widths, .. } => assert!(user_widths.is_none()),
            other => panic!("expected Table, got: {other:?}"),
        }
    }

    #[test]
    fn parse_list_item_text_present() {
        let blocks = parse("- item one\n- item two\n");
        if let Block::List { items, .. } = &blocks[0] {
            assert!(!items.is_empty(), "list has no items");
            assert!(!items[0].blocks.is_empty(), "first item has no blocks");
            if let Block::Paragraph { inlines, .. } = &items[0].blocks[0] {
                let text = super::super::ast::inlines_to_plain(inlines);
                assert!(text.contains("item one"), "text was: {text:?}");
            } else {
                panic!("First block is not a Paragraph: {:?}", items[0].blocks[0]);
            }
        } else {
            panic!("Expected List");
        }
    }

    #[test]
    fn image_only_paragraph_promotes_to_image_block() {
        let blocks = parse("![cat](cat.png)\n");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            Block::ImageBlock { alt, url, .. } => {
                assert_eq!(alt, "cat");
                assert_eq!(url, "cat.png");
            }
            other => panic!("expected ImageBlock, got {other:?}"),
        }
    }

    #[test]
    fn image_with_surrounding_whitespace_still_promotes() {
        // pulldown-cmark can attach zero-width text inlines around an image.
        let blocks = parse("   ![dog](dog.png)   \n");
        assert!(
            matches!(&blocks[0], Block::ImageBlock { url, .. } if url == "dog.png"),
            "got {:?}",
            blocks[0]
        );
    }

    #[test]
    fn mixed_content_paragraph_keeps_inline_image() {
        let blocks = parse("Prefix ![cat](cat.png) suffix\n");
        match &blocks[0] {
            Block::Paragraph { inlines, .. } => {
                assert!(inlines.iter().any(|i| matches!(i, Inline::Image { .. })));
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
    }

    #[test]
    fn multiple_stacked_image_paragraphs_each_promote() {
        let blocks = parse("![a](a.png)\n\n![b](b.png)\n");
        let image_blocks: Vec<_> = blocks
            .iter()
            .filter(|b| matches!(b, Block::ImageBlock { .. }))
            .collect();
        assert_eq!(image_blocks.len(), 2);
    }

    #[test]
    fn paragraph_with_two_images_does_not_promote() {
        // Mixed content: both stay inline `[Image: alt]` placeholders.
        let blocks = parse("![a](a.png) ![b](b.png)\n");
        assert!(matches!(&blocks[0], Block::Paragraph { .. }));
    }

    // ── HTML comment promotion ────────────────────────────────────────────

    #[test]
    fn block_level_html_comment_promotes_to_html_comment() {
        let blocks = parse("<!-- hello -->\n");
        assert_eq!(blocks.len(), 1, "got {blocks:?}");
        assert!(
            matches!(&blocks[0], Block::HtmlComment(body, _) if body.trim() == "<!-- hello -->"),
            "got {:?}",
            blocks[0]
        );
    }

    #[test]
    fn block_level_html_tag_is_not_promoted() {
        let blocks = parse("<div>stuff</div>\n");
        assert!(matches!(&blocks[0], Block::Html(..)), "got {:?}", blocks[0]);
    }

    #[test]
    fn isolated_tui_columns_comment_not_adjacent_to_table_stays_hidden_comment() {
        // With no table to absorb it, the comment must survive as a hidden
        // `Block::HtmlComment` rather than being dropped.
        let blocks = parse("<!-- tui-columns: [10, 20, 30] -->\n\nSome text.\n");
        assert!(
            matches!(&blocks[0], Block::HtmlComment(..)),
            "got {:?}",
            blocks[0]
        );
        assert!(matches!(&blocks[1], Block::Paragraph { .. }));
    }

    #[test]
    fn inline_html_comment_produces_inline_html_comment_variant() {
        let blocks = parse("hello <!-- aside --> world\n");
        match &blocks[0] {
            Block::Paragraph { inlines, .. } => {
                assert!(
                    inlines.iter().any(|i| matches!(i, Inline::HtmlComment(_))),
                    "inlines: {inlines:?}"
                );
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
    }

    #[test]
    fn inline_html_tag_keeps_its_source() {
        let blocks = parse("line <br> end\n");
        match &blocks[0] {
            Block::Paragraph { inlines, .. } => {
                assert!(
                    inlines
                        .iter()
                        .any(|i| matches!(i, Inline::Html(t) if t.contains("<br>"))),
                    "inlines: {inlines:?}"
                );
                assert!(!inlines.iter().any(|i| matches!(i, Inline::HtmlComment(_))));
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
    }

    #[test]
    fn tui_columns_still_absorbed_after_html_comment_promotion() {
        // The attach pass must still consume the comment after the generic
        // `promote_html_comments` has converted it.
        let src = "| a | b |\n|---|---|\n| 1 | 2 |\n<!-- tui-columns: [10, 20] -->\n";
        let blocks = parse(src);
        assert_eq!(blocks.len(), 1);
        assert!(matches!(
            &blocks[0],
            Block::Table {
                user_widths: Some(_),
                ..
            }
        ));
    }

    /// A comment inside a container is promoted like a top-level one, and a widths comment
    /// right after a nested table gives that table its widths.  The comment block stays (it
    /// holds its line in the container), but renders nothing.
    #[test]
    fn nested_comments_are_promoted_and_tui_columns_attach() {
        let src =
            "- item\n\n  | a | b |\n  |---|---|\n  | 1 | 2 |\n  <!-- tui-columns: [5, _] -->\n\n\
                   > quote\n>\n> <!-- note -->\n";
        let blocks = parse(src);
        let [Block::List { items, .. }, Block::BlockQuote { blocks: quoted, .. }] =
            blocks.as_slice()
        else {
            panic!("got {blocks:?}");
        };
        assert!(
            matches!(
                items[0].blocks.as_slice(),
                [
                    Block::Paragraph { .. },
                    Block::Table { user_widths: Some(w), .. },
                    Block::HtmlComment(..),
                ] if w == &[Some(5), None]
            ),
            "got {:?}",
            items[0].blocks
        );
        assert!(
            matches!(quoted.last(), Some(Block::HtmlComment(..))),
            "got {quoted:?}"
        );
    }

    // ── Loose-list spacing ───────────────────────────────────────

    /// The single `Block::List` in `blocks` — loose lists stay one block, so every test
    /// below asserts against one list plus the blank lines between its items' spans.
    fn only_list(blocks: &[Block]) -> (&[ListItem], bool, Option<u64>) {
        let lists: Vec<&Block> = blocks
            .iter()
            .filter(|b| matches!(b, Block::List { .. }))
            .collect();
        assert_eq!(lists.len(), 1, "expected exactly one list, got {blocks:?}");
        match lists[0] {
            Block::List {
                items,
                ordered,
                start,
                ..
            } => (items, *ordered, *start),
            _ => unreachable!(),
        }
    }

    /// Blank source lines between each item's span and the previous one's — what the renderer
    /// spaces a loose list with.
    fn blanks_before(items: &[ListItem]) -> Vec<usize> {
        let mut prev_end: Option<u32> = None;
        items
            .iter()
            .map(|it| {
                let gap = prev_end.map_or(0, |end| it.span.start.saturating_sub(end));
                prev_end = Some(it.span.end);
                gap as usize
            })
            .collect()
    }

    #[test]
    fn ordered_list_blank_between_items_stays_one_list_with_a_gap() {
        // A blank makes the list loose but keeps it one ordered list; numbering comes
        // straight from pulldown-cmark and the item after the blank counts 1.
        let blocks = parse("1. a\n2. b\n\n3. c\n4. d\n");
        let (items, ordered, start) = only_list(&blocks);
        assert!(ordered);
        assert_eq!(start, Some(1));
        assert_eq!(items.len(), 4);
        assert_eq!(blanks_before(items), vec![0, 0, 1, 0]);
    }

    #[test]
    fn ordered_list_restart_numbering_no_longer_splits() {
        // Source numbers restart at 1 after the blank, but CommonMark makes this one
        // loose list, so it renders 1,2,3,4.
        let blocks = parse("1. a\n2. b\n\n1. c\n2. d\n");
        let (items, ordered, start) = only_list(&blocks);
        assert!(ordered);
        assert_eq!(start, Some(1));
        assert_eq!(items.len(), 4);
        assert_eq!(blanks_before(items), vec![0, 0, 1, 0]);
    }

    #[test]
    fn bullet_list_blank_between_items_stays_one_list_with_a_gap() {
        let blocks = parse("- a\n- b\n\n- c\n- d\n");
        let (items, ordered, _) = only_list(&blocks);
        assert!(!ordered);
        assert_eq!(items.len(), 4);
        assert_eq!(blanks_before(items), vec![0, 0, 1, 0]);
    }

    #[test]
    fn a_blank_in_an_items_fenced_code_block_is_not_a_gap() {
        // A blank inside an embedded fence is not an inter-item separator.
        let src = "- intro\n  ```toml\n  [a]\n\n  [b]\n  ```\n  trailing\n- next item\n";
        let blocks = parse(src);
        let (items, _, _) = only_list(&blocks);
        assert_eq!(items.len(), 2);
        assert_eq!(blanks_before(items), vec![0, 0]);
    }

    #[test]
    fn ordered_list_without_blank_lines_has_no_gaps() {
        let blocks = parse("1. a\n2. b\n3. c\n");
        let (items, ordered, _) = only_list(&blocks);
        assert!(ordered);
        assert_eq!(items.len(), 3);
        assert_eq!(blanks_before(items), vec![0, 0, 0]);
    }

    #[test]
    fn nested_list_with_blank_line_inside_top_level_item_stays_one_list() {
        // Only gaps between items at the same indent level count.
        let blocks = parse("- outer\n  - nested\n- next\n");
        let (items, _, _) = only_list(&blocks);
        assert_eq!(items.len(), 2);
        assert_eq!(blanks_before(items), vec![0, 0]);
    }

    #[test]
    fn every_blank_separated_item_has_its_gap() {
        let blocks = parse("1. a\n\n1. b\n\n1. c\n");
        let (items, ordered, start) = only_list(&blocks);
        assert!(ordered);
        assert_eq!(start, Some(1));
        assert_eq!(items.len(), 3);
        assert_eq!(blanks_before(items), vec![0, 1, 1]);
    }

    #[test]
    fn an_interior_blank_is_not_a_gap() {
        // A blank interior to an item's content is not an inter-item separator.
        let blocks = parse("- a\n\n  cont\n- b\n");
        let (items, _, _) = only_list(&blocks);
        assert_eq!(items.len(), 2);
        assert_eq!(blanks_before(items), vec![0, 0]);
    }

    #[test]
    fn double_blank_between_items_counts_two() {
        let blocks = parse("- a\n\n\n- b\n");
        let (items, _, _) = only_list(&blocks);
        assert_eq!(items.len(), 2);
        assert_eq!(blanks_before(items), vec![0, 2]);
    }

    #[test]
    fn multi_line_item_content_before_separator_blank_counts_one() {
        // Only the blank directly above item 2 is counted.
        let src = "1. **first** item\n   continuation\n\n   ```rust\n   let x = 1;\n   ```\n\n2. second\n";
        let blocks = parse(src);
        let (items, _, _) = only_list(&blocks);
        assert_eq!(items.len(), 2);
        assert_eq!(blanks_before(items), vec![0, 1]);
    }

    // ── Source positions ──────────────────────────────────────────────────

    fn first_src(src: &str) -> SrcLines {
        parse_raw(src)[0].src().cloned().expect("a leaf")
    }

    #[test]
    fn paragraph_lines_start_past_container_prefixes_and_markers() {
        assert_eq!(first_src("a\n  b\n"), src_lines(0, &[Some(0), Some(2)]));
        let Block::BlockQuote { blocks, span, .. } = &parse_raw("> a\n> b\nlazy\n")[0] else {
            panic!("expected a quote");
        };
        assert_eq!(*span, 0..3);
        assert_eq!(
            blocks[0].src(),
            Some(&src_lines(0, &[Some(2), Some(2), Some(0)]))
        );
    }

    /// A line holding nothing but a hard break's `\` starts at it: the break after another
    /// break begins the line between them.  It used to have no column, so the rows below it
    /// shifted up a line.
    #[test]
    fn a_line_of_only_a_hard_break_starts_at_its_backslash() {
        assert_eq!(
            first_src("a\n\\\nb\n"),
            src_lines(0, &[Some(0), Some(0), Some(0)])
        );
        assert_eq!(
            first_src("a [\n  \\\n](u)\n"),
            src_lines(0, &[Some(0), Some(2), Some(0)])
        );
    }

    #[test]
    fn chrome_lines_are_none() {
        // Fences, a setext underline, a table's delimiter row.
        assert_eq!(
            first_src("```rust\nx\n```\n"),
            src_lines(0, &[None, Some(0), None])
        );
        assert_eq!(first_src("Title\n---\n"), src_lines(0, &[Some(0), None]));
        assert_eq!(
            first_src("| a | b |\n|---|---|\n| 1 | 2 |\n"),
            src_lines(0, &[Some(0), None, Some(0)])
        );
        // An unclosed fence has no closing line.
        assert_eq!(first_src("```\nx\n"), src_lines(0, &[None, Some(0)]));
    }

    #[test]
    fn a_code_blocks_blank_line_has_a_column() {
        // pulldown-cmark folds a blank code line into the previous line's text; it is still a
        // body line, and it has no prefix to skip.
        assert_eq!(
            first_src("    a\n\n    b\n"),
            src_lines(0, &[Some(4), Some(0), Some(4)])
        );
        // CRLF the same: the blank line's text starts at its `\r`, not past it.
        assert_eq!(
            first_src("```\r\nx\r\n\r\ny\r\n```\r\n"),
            src_lines(0, &[None, Some(0), Some(0), Some(0), None])
        );
    }

    #[test]
    fn a_rule_and_a_comment_record_where_they_start() {
        assert_eq!(first_src("  ***\n"), src_lines(0, &[Some(2)]));
        let blocks = parse("<!-- a\nb -->\n");
        assert_eq!(blocks[0].src(), Some(&src_lines(0, &[Some(0), Some(0)])));
    }

    #[test]
    fn nested_leaves_are_relative_to_their_top_level_block() {
        let blocks = parse_raw("intro\n\n- a\n- ```bash\n  code\n  ```\n\n  tail\n");
        let Block::List { items, span, .. } = &blocks[1] else {
            panic!("expected a list: {blocks:?}");
        };
        assert_eq!(*span, 0..6);
        assert_eq!(items[0].span, 0..1);
        assert_eq!(items[1].span, 1..6);
        // The fence opens on the marker line, so its first line is chrome; the body is past
        // the item's indent.
        assert_eq!(
            items[1].blocks[0].src(),
            Some(&src_lines(1, &[None, Some(2), None]))
        );
        assert_eq!(items[1].blocks[1].src(), Some(&src_lines(5, &[Some(2)])));
    }

    #[test]
    fn a_task_marker_is_not_content() {
        for src in ["- [ ] task\n", "- [ ] a\n\n- [x] b\n"] {
            let Block::List { items, .. } = &parse_raw(src)[0] else {
                panic!("expected a list");
            };
            assert_eq!(
                items[0].blocks[0].src(),
                Some(&src_lines(0, &[Some(6)])),
                "{src:?}"
            );
        }
    }

    #[test]
    fn an_item_span_stops_at_its_content_not_its_trailing_blanks() {
        // pulldown-cmark's item range runs through the bare `>` below it.
        let Block::BlockQuote { blocks, span, .. } = &parse_raw("> - a\n>\n> - b\n>\n> tail\n")[0]
        else {
            panic!("expected a quote");
        };
        assert_eq!(*span, 0..5);
        let Block::List { items, span, .. } = &blocks[0] else {
            panic!("expected a list");
        };
        assert_eq!(*span, 0..3);
        assert_eq!([items[0].span.clone(), items[1].span.clone()], [0..1, 2..3]);
        assert_eq!(blocks[1].span(), 4..5);
    }

    /// A tab the container consumes part of: pulldown-cmark synthesizes its unconsumed columns
    /// as spaces placed past the tab, but a raw char column can only name the tab itself.
    #[test]
    fn content_starting_inside_a_tab_records_the_tabs_own_column() {
        // A continuation line indented by a tab: the tab is whitespace, `b` is the content.
        let Block::List { items, .. } = &parse_raw("- a\n\tb\n")[0] else {
            panic!("expected a list");
        };
        assert_eq!(
            items[0].blocks[0].src(),
            Some(&src_lines(0, &[Some(2), Some(1)]))
        );
        // The item takes two of the first tab's columns, and the indented code begins two
        // columns into the second tab.
        let Block::List { items, .. } = &parse_raw("- a\n\n\t\tcode\n")[0] else {
            panic!("expected a list");
        };
        assert_eq!(items[0].blocks[1].src(), Some(&src_lines(2, &[Some(1)])));
    }

    /// An HTML block's leading spaces arrive as an empty-range `Text` placed past them; the
    /// recorder counts back over those spaces only, never into the container's prefix.
    #[test]
    fn indented_html_starts_at_its_indent_not_inside_the_prefix() {
        let Block::BlockQuote { blocks, .. } = &parse_raw(">   <div>\n")[0] else {
            panic!("expected a quote");
        };
        assert_eq!(blocks[0].src(), Some(&src_lines(0, &[Some(2)])));
        let Block::List { items, .. } = &parse_raw("- a\n\n   <div>\n")[0] else {
            panic!("expected a list");
        };
        assert_eq!(items[0].blocks[1].src(), Some(&src_lines(2, &[Some(2)])));
    }

    /// A column is bounded by line length, not terminal width, so it must not narrow to `u16`.
    #[test]
    fn a_column_past_u16_max_is_recorded_whole() {
        let src = format!("> a\n{}b\n", " ".repeat(70_000));
        let Block::BlockQuote { blocks, .. } = &parse_raw(&src)[0] else {
            panic!("expected a quote");
        };
        assert_eq!(
            blocks[0].src(),
            Some(&src_lines(0, &[Some(2), Some(70_000)]))
        );
    }

    #[test]
    fn a_multi_line_code_span_continues_on_its_first_lines_row() {
        assert_eq!(
            first_src("a `b\nc` d\ne\n"),
            src_lines(0, &[Some(0), None, Some(0)])
        );
    }

    /// A tight item's text is a bare inline run, which can open with any inline event.
    #[test]
    fn a_tight_item_keeps_content_that_opens_with_math_html_or_a_footnote() {
        for (src, first) in [
            (
                "- $x$ y\n",
                Inline::Math {
                    source: "x".into(),
                    display: false,
                },
            ),
            ("- <b>x</b> y\n", Inline::Html("<b>".into())),
            (
                "- [^n] y\n\n[^n]: note\n",
                Inline::FootnoteReference { label: "n".into() },
            ),
        ] {
            let Block::List { items, .. } = &parse_raw(src)[0] else {
                panic!("expected a list: {src:?}");
            };
            let Block::Paragraph {
                inlines,
                src: lines,
            } = &items[0].blocks[0]
            else {
                panic!("expected a paragraph: {src:?}");
            };
            assert_eq!(inlines[0], first, "{src:?}");
            assert_eq!(*lines, src_lines(0, &[Some(2)]), "{src:?}");
        }
    }

    /// GFM has a task box only at the start of a paragraph, so `[ ]` opening a setext heading
    /// is the heading's literal text (pulldown-cmark reports it as a task marker regardless).
    #[test]
    fn a_task_box_opening_a_heading_is_its_text() {
        for (src, text) in [("- [ ] a\n  ---\n", "[ ] a"), ("- [X] a\n  ===\n", "[X] a")] {
            let Block::List { items, .. } = &parse_raw(src)[0] else {
                panic!("expected a list");
            };
            assert_eq!(items[0].task, None, "{src:?}");
            let Block::Heading {
                inlines,
                src: lines,
                ..
            } = &items[0].blocks[0]
            else {
                panic!("expected a heading: {src:?}");
            };
            assert_eq!(inlines_to_plain(inlines), text, "{src:?}");
            assert_eq!(*lines, src_lines(0, &[Some(2), None]), "{src:?}");
        }
    }

    /// The closing `](u)` is the line's only event, an `End` repeating the whole link's range.
    #[test]
    fn a_line_opening_with_a_links_close_has_a_column() {
        assert_eq!(
            first_src("[a\n](u)\nc\n"),
            src_lines(0, &[Some(0), Some(0), Some(0)])
        );
        assert_eq!(
            first_src("x [a\n](u) t\n"),
            src_lines(0, &[Some(0), Some(0)])
        );
        let Block::BlockQuote { blocks, .. } = &parse_raw("> x [a\n>  ](u)\n")[0] else {
            panic!("expected a quote");
        };
        assert_eq!(blocks[0].src(), Some(&src_lines(0, &[Some(2), Some(3)])));
    }

    /// Alt text renders on the image's first row, whatever lines it spans.
    #[test]
    fn a_multi_line_image_continues_on_its_first_lines_row() {
        assert_eq!(
            first_src("x ![a\nb](x)\nc\n"),
            src_lines(0, &[Some(0), None, Some(0)])
        );
        // A code span inside the alt doesn't cut the image's run short.
        assert_eq!(
            first_src("![`a\nb` c\nd](x)\ne\n"),
            src_lines(0, &[Some(0), None, None, Some(0)])
        );
    }

    #[test]
    fn promotions_keep_the_replaced_blocks_lines() {
        assert_eq!(
            parse("  ![cat](cat.png)\n")[0],
            Block::ImageBlock {
                alt: "cat".into(),
                url: "cat.png".into(),
                src: src_lines(0, &[Some(2)]),
            }
        );
    }

    #[test]
    fn a_split_formula_is_relative_to_its_own_range() {
        let src = "$$\nx\n$$\n$$\ny\n$$\n";
        let (mut blocks, mut ranges) = parse_raw_with_ranges(src);
        split_display_math_paragraphs(&mut blocks, &mut ranges, src);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        for block in &blocks {
            assert_eq!(block.src(), Some(&src_lines(0, &[Some(0), Some(0), None])));
        }
    }

    // ── Footnotes ─────────────────────────────────────────────────────────

    #[test]
    fn footnote_reference_and_definition_parse() {
        let blocks = parse("Text.[^1]\n\n[^1]: The note.\n");
        match &blocks[0] {
            Block::Paragraph { inlines, .. } => {
                assert!(
                    inlines.iter().any(
                        |i| matches!(i, Inline::FootnoteReference { label, .. } if label == "1")
                    ),
                    "inlines: {inlines:?}"
                );
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, Block::FootnoteDefinition { label, .. } if label == "1")),
            "blocks: {blocks:?}"
        );
    }

    #[test]
    fn footnote_labels_are_preserved_verbatim() {
        // Raw labels are never remapped to display numbers, so a marker can't diverge
        // from the source: `3` is referenced before `1` and each keeps its label.
        let src = "First[^3] then[^1].\n\n[^1]: one.\n\n[^3]: three.\n";
        let blocks = parse(src);
        let mut ref_labels: Vec<String> = Vec::new();
        for b in &blocks {
            if let Block::Paragraph { inlines, .. } = b {
                for i in inlines {
                    if let Inline::FootnoteReference { label } = i {
                        ref_labels.push(label.clone());
                    }
                }
            }
        }
        assert_eq!(ref_labels, vec!["3".to_string(), "1".to_string()]);
        let def_labels: Vec<String> = blocks
            .iter()
            .filter_map(|b| match b {
                Block::FootnoteDefinition { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(def_labels, vec!["1".to_string(), "3".to_string()]);
    }

    #[test]
    fn undefined_footnote_reference_stays_literal_text() {
        // A reference with no definition is literal text.
        let blocks = parse("A dangling[^x] marker.\n");
        match &blocks[0] {
            Block::Paragraph { inlines, .. } => {
                assert!(
                    !inlines
                        .iter()
                        .any(|i| matches!(i, Inline::FootnoteReference { .. })),
                    "undefined ref should not parse as a footnote: {inlines:?}"
                );
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parse_yaml_frontmatter() {
        let blocks = parse("---\ntitle: Foo\ntags: [a]\n---\n\nBody.\n");
        assert_eq!(
            blocks[0],
            Block::MetadataBlock {
                kind: MetadataKind::Yaml,
                content: "title: Foo\ntags: [a]\n".into(),
                src: src_lines(0, &[None, Some(0), Some(0), None]),
            }
        );
    }

    #[test]
    fn parse_toml_frontmatter() {
        let blocks = parse("+++\ntitle = \"Foo\"\n+++\n\nBody.\n");
        assert_eq!(
            blocks[0],
            Block::MetadataBlock {
                kind: MetadataKind::Toml,
                content: "title = \"Foo\"\n".into(),
                src: src_lines(0, &[None, Some(0), None]),
            }
        );
    }

    /// Frontmatter is data, not prose: verbatim, with no smart punctuation or inline
    /// parsing, so a quoted value or a glob's `*` round-trips unchanged.
    #[test]
    fn frontmatter_content_is_verbatim() {
        let blocks = parse("---\nglob: \"src/*.rs\" -- x\n---\n\nBody.\n");
        let Block::MetadataBlock { content, .. } = &blocks[0] else {
            panic!("expected a metadata block, got: {:?}", blocks[0]);
        };
        assert_eq!(content, "glob: \"src/*.rs\" -- x\n");
    }

    /// Frontmatter is the *first* thing in a file, but pulldown-cmark's extension is not
    /// anchored that way: an unguarded `---` above a heading would open a metadata block
    /// that the next `---` closes.
    #[test]
    fn a_mid_document_rule_pair_stays_prose() {
        let blocks = parse("Intro.\n\n---\n## Section 2\n\nText.\n\n---\n## Section 3\n");
        assert!(
            !blocks
                .iter()
                .any(|b| matches!(b, Block::MetadataBlock { .. })),
            "got: {blocks:?}",
        );
        assert!(
            matches!(blocks[1], Block::HorizontalRule { .. }),
            "got: {blocks:?}"
        );
    }

    /// Opening `+++` enables only the TOML flavor, so a later `---` pair can't be claimed.
    #[test]
    fn a_toml_opening_file_does_not_claim_a_later_dash_pair() {
        let blocks = parse("+++\na = 1\n+++\n\n---\nSection\n---\n\nEnd.\n");
        let metadata: Vec<_> = blocks
            .iter()
            .filter(|b| matches!(b, Block::MetadataBlock { .. }))
            .collect();
        assert_eq!(metadata.len(), 1, "got: {blocks:?}");
        assert_eq!(
            metadata[0],
            &Block::MetadataBlock {
                kind: MetadataKind::Toml,
                content: "a = 1\n".into(),
                src: src_lines(0, &[None, Some(0), None]),
            }
        );
    }

    /// Hugo / Jekyll / Obsidian all require the delimiter at byte 0.
    #[test]
    fn a_delimiter_below_a_blank_first_line_is_not_frontmatter() {
        let blocks = parse("\n---\ntitle: Foo\n---\n\nBody.\n");
        assert!(
            !blocks
                .iter()
                .any(|b| matches!(b, Block::MetadataBlock { .. })),
            "got: {blocks:?}",
        );
    }

    #[test]
    fn an_unclosed_frontmatter_delimiter_stays_a_rule() {
        let blocks = parse("---\ntitle: Foo\n\nBody.\n");
        assert!(
            matches!(blocks[0], Block::HorizontalRule { .. }),
            "got: {blocks:?}"
        );
    }
}

#[cfg(test)]
mod math_regression_tests {
    use super::*;
    use crate::markdown::ast::{Block, Inline};

    /// Dollar amounts in prose must not be swallowed as math: an unclosed
    /// `$` (only one delimiter) stays literal text.
    #[test]
    fn dollar_amount_stays_text() {
        let blocks = parse("Cost: $5 and $10 total.\n");
        assert!(
            matches!(&blocks[0], Block::Paragraph { inlines, .. } if inlines.iter().all(|i| !matches!(i, Inline::Math { .. }))),
            "unclosed $ must not parse as math: {:?}",
            blocks
        );
    }

    /// Inline `$x$` parses as non-display math inside a mixed paragraph.
    #[test]
    fn inline_math_parses_non_display() {
        let blocks = parse("Solve $x^2$ for x.\n");
        assert!(
            matches!(&blocks[0], Block::Paragraph { inlines, .. } if inlines.iter().any(|i| matches!(i, Inline::Math { display: false, .. }))),
            "expected inline math: {:?}",
            blocks
        );
    }

    /// Escaped `\$` stays literal text (pulldown backslash-escape).
    #[test]
    fn escaped_dollar_stays_text() {
        let blocks = parse(r"Price: \$5.\n");
        assert!(
            matches!(&blocks[0], Block::Paragraph { inlines, .. } if !inlines.iter().any(|i| matches!(i, Inline::Math { .. }))),
            "escaped $ must stay text: {:?}",
            blocks
        );
    }
}

#[cfg(test)]
mod math_bracket_tests {
    use super::*;
    use crate::markdown::ast::{Block, Inline};

    /// LaTeX `\[ ... \]` display math: pulldown-cmark 0.13 does not parse
    /// it (only `$` / `$$`), so today it arrives as literal text.  Phase 1
    /// keeps this behaviour — `\[..\]` is NOT promoted — until a custom
    /// pre-scan exists.  This test pins that decision so a future change
    /// is deliberate.
    #[test]
    fn bracket_math_is_not_parsed_yet() {
        let blocks = parse(
            r"\[
x^2
\]
",
        );
        assert!(
            matches!(&blocks[0], Block::Paragraph { inlines, .. } if inlines.iter().all(|i| !matches!(i, Inline::Math { .. }))),
            r"\[..\] must stay literal until custom pre-scan lands: {:?}",
            blocks
        );
        // Sanity: the paragraph is NOT a lone display-math paragraph.
        assert!(
            !matches!(&blocks[0], Block::Paragraph { inlines, .. } if inlines.len() == 1 && matches!(&inlines[0], Inline::Math { display: true, .. }))
        );
    }
}
