//! Link-following and back/forward navigation: the [`NavEntry`] stack record,
//! the [`App`] methods over `nav_back` / `nav_forward`, the buffer-replacement
//! helper [`App::load_file_into_editor`], and the [`App::follow_link`]
//! dispatcher.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::Result;
use image::ImageFormat;

use crate::app::flash::MessageKind;
use crate::app::modal;
use crate::config::cursor_key;
use crate::docs::DocId;
use crate::document::Buffer;
use crate::editor::link::{url_opens_without_asking, LinkTarget};
use crate::editor::{mouse_ops, EditorState, Mode};
use crate::ui::{EditorViewState, ModalKind};

use super::App;

/// Where a [`NavEntry`] restores to.
#[derive(Debug, Clone)]
pub(super) enum NavDest {
    /// A file to load before restoring scroll/cursor/mode.  A cross-file
    /// restore passes through the dirty guard.
    File(PathBuf),
    /// A position within the *currently loaded* document (footnote follow,
    /// `#heading` jump, footnote back-link): no reload, no dirty guard, and no
    /// path — so history is recorded even for an unsaved `[No file]` buffer.
    ///
    /// `footnote` names the footnote whose reference was followed to leave this
    /// position (`None` for a heading jump), so a definition's back-link can
    /// distinguish "I arrived by following *this* footnote" from an unrelated
    /// jump sitting on the stack.
    InDocument { footnote: Option<String> },
    /// A page of the embedded manual, named by id because it has no path — the
    /// text lives in the binary.
    EmbeddedDoc(DocId),
}

/// A destination held across the dirty guard, which has to name it in its prose
/// and resume it on Save / Discard.  Not a `PathBuf`: a manual page would need a
/// fake one, which every point treating a path as a real file (the watcher,
/// `Save`, the own-write hash) would then have to recognize and strip.
#[derive(Debug, Clone)]
pub(crate) enum NavPending {
    File(PathBuf),
    Doc(DocId),
}

impl NavPending {
    /// How the destination is named in the dirty guard's prose.
    pub(crate) fn display_name(&self) -> String {
        match self {
            NavPending::File(p) => p.display().to_string(),
            NavPending::Doc(id) => format!("the {} documentation", id.title()),
        }
    }
}

/// One entry on [`App::nav_back`] / [`App::nav_forward`]: enough state to
/// restore the exact scroll / cursor / mode a position was left in.
#[derive(Debug, Clone)]
pub(super) struct NavEntry {
    pub(super) dest: NavDest,
    pub(super) scroll: usize,
    pub(super) cursor_offset: usize,
    pub(super) mode: Mode,
}

/// True when `path` ends in `.md` / `.markdown` (case-insensitive) — "is this a
/// file edamame handles?".
///
/// Shared by `App::follow_link` (open in-editor or hand to the OS?) and
/// [`super::difftool::is_markdown_pair`] (is a `--diff` pair reviewable?) rather
/// than copied: the two disagreeing is how a `git difftool` walk would open a
/// full-screen review of a shell script.
pub(super) fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            lower == "md" || lower == "markdown"
        })
        .unwrap_or(false)
}

/// The raster formats a local link opens without a confirmation.  SVG is left out: it often
/// opens in a browser, which runs its scripts.
const IMAGE_FORMATS_OPENED_WITHOUT_ASKING: [ImageFormat; 5] = [
    ImageFormat::Png,
    ImageFormat::Jpeg,
    ImageFormat::Gif,
    ImageFormat::WebP,
    ImageFormat::Bmp,
];

/// Whether a local non-Markdown file may go to the OS opener with no confirmation (issue
/// #120): it is a regular file whose extension and leading bytes both name a raster image.
/// The extension is what picks the application on Windows and macOS; the bytes are what a
/// Linux opener may sniff instead, so an executable named `x.png` asks.  The regular-file
/// check comes first so a FIFO named `x.png` can't block the read.
fn local_file_opens_without_asking(path: &Path) -> bool {
    let is_listed = |format: ImageFormat| IMAGE_FORMATS_OPENED_WITHOUT_ASKING.contains(&format);
    let named_as_image = ImageFormat::from_path(path).is_ok_and(is_listed);
    named_as_image
        && std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
        && leading_bytes(path).is_some_and(|head| image::guess_format(&head).is_ok_and(is_listed))
}

/// The first bytes of `path`: enough for `image::guess_format` to tell every listed format.
fn leading_bytes(path: &Path) -> Option<Vec<u8>> {
    let mut head = Vec::with_capacity(16);
    File::open(path)
        .ok()?
        .take(16)
        .read_to_end(&mut head)
        .ok()?;
    Some(head)
}

/// `path` relative to `base_dir` (the current document's folder) when it lies
/// inside it, so a message names a link target as written rather than its
/// resolution; otherwise `path` whole.
fn shown_path<'a>(path: &'a Path, base_dir: Option<&Path>) -> &'a Path {
    base_dir
        .and_then(|dir| path.strip_prefix(dir).ok())
        .unwrap_or(path)
}

/// The error for a local link whose target does not exist.  An extensionless
/// target with a Markdown file next to it gets a hint — the `[x](docs/page)`
/// slip, which otherwise reads as a dead link.
fn missing_link_target_message(path: &Path, base_dir: Option<&Path>) -> String {
    let shown = shown_path(path, base_dir);
    let mut message = format!("File not found: {}", shown.display());
    if path.extension().is_none() && path.with_extension("md").is_file() {
        message.push_str(&format!(
            " (did you mean {}?)",
            shown.with_extension("md").display()
        ));
    }
    message
}

/// The error for a Markdown file that exists but failed to load, its path
/// shown as [`missing_link_target_message`] shows one.  Only the root cause is
/// kept: `Buffer::load_file`'s context would repeat the path, absolute.
fn load_failure_message(path: &Path, base_dir: Option<&Path>, err: &anyhow::Error) -> String {
    format!(
        "Can't open {}: {}",
        shown_path(path, base_dir).display(),
        err.root_cause()
    )
}

impl App {
    /// Resolve the link under the keyboard cursor.  Shares
    /// `mouse_ops::link_at_offset` with the mouse path, so `FollowLink` behaves
    /// identically whichever device fired it.
    pub(super) fn resolve_link_at_cursor(&self) -> Option<LinkTarget> {
        let cursor_byte = self
            .editor
            .buffer
            .rope()
            .char_to_byte(self.editor.cursor.offset);
        let source = self.editor.buffer.contents();
        // Unambiguous (`[^…]` with no `(url)`), so checked first.
        if let Some(target) = mouse_ops::footnote_at_offset(&source, cursor_byte) {
            return Some(target);
        }
        let url = mouse_ops::link_at_offset(&source, cursor_byte)?;
        Some(LinkTarget::parse(&url, self.base_dir()))
    }

    /// The current document's folder: what its relative links resolve against.
    fn base_dir(&self) -> Option<&Path> {
        self.file_path.as_deref().and_then(Path::parent)
    }

    /// Follow `target` by its classified kind.  A no-op for an unknown heading
    /// slug and when the dirty guard intercepts; an empty anchor (`#`) goes to
    /// the top.
    pub(super) fn follow_link(&mut self, target: LinkTarget, doc_height: usize, doc_width: usize) {
        match target {
            // Confirmed first: an unlisted scheme or `mailto:` field (issue #120).
            LinkTarget::Url(url) if !url_opens_without_asking(&url) => {
                self.confirm_open(modal::ConfirmTarget::Url(url));
            }
            LinkTarget::Url(url) => {
                self.spawn_open_worker(url);
            }
            LinkTarget::OtherHost(url) => {
                self.notify(
                    format!("Not opened: {url} is a network or device path"),
                    ModalKind::Error,
                );
            }
            LinkTarget::Anchor(slug) => {
                self.scroll_to_heading(&slug, doc_height, doc_width);
            }
            LinkTarget::Footnote(label) => {
                self.follow_footnote_reference(&label, doc_height, doc_width);
            }
            LinkTarget::FootnoteBack(label) => {
                self.follow_footnote_back_link(&label, doc_height, doc_width);
            }
            LinkTarget::LocalFile { path, fragment } => {
                // A link inside a manual page resolves against the *embedded*
                // set: the page is pathless, so `LinkTarget::parse` had no
                // `base_dir` and returned a bare relative path, which the branch
                // below would resolve against the process's working directory —
                // opening whatever `security.md` sits next to the user's shell.
                //
                // Gated here rather than in `LinkTarget::parse`, which is pure
                // and must keep answering the same way for an ordinary document
                // that links to a file of its own by one of these names.
                if self.open_doc.is_some() {
                    match crate::docs::resolve_doc_reference(&path, fragment) {
                        crate::docs::DocLinkResolution::Doc(id, frag) => {
                            // No dirty guard: a manual page is read-only, so
                            // `dirty` cannot be set while one is open.
                            self.open_doc_page(id, frag, doc_height, doc_width);
                        }
                        // Ships in the repository but not in the binary (the
                        // contributor docs, the root `SECURITY.md`).
                        crate::docs::DocLinkResolution::External(url) => {
                            self.spawn_open_worker(url);
                        }
                    }
                    return;
                }
                // Checked before either branch: the OS opener reports a missing
                // file only as an opaque exit status, and a missing Markdown
                // file needn't pass through the dirty guard first.  Only a
                // confirmed miss: an I/O error (an unreadable folder) falls
                // through, so the loader or opener reports the real cause.
                if matches!(path.try_exists(), Ok(false)) {
                    let message = missing_link_target_message(&path, self.base_dir());
                    self.notify(message, ModalKind::Error);
                    return;
                }
                if is_markdown_path(&path) {
                    if self.editor.dirty {
                        self.open_dirty_guard(NavPending::File(path), fragment);
                    } else {
                        let _ = self.navigate_to_file_at(path, fragment, doc_height, doc_width);
                    }
                } else if local_file_opens_without_asking(&path) {
                    self.spawn_open_worker(path);
                } else {
                    self.confirm_open(modal::ConfirmTarget::File(path));
                }
            }
        }
    }

    fn confirm_open(&mut self, target: modal::ConfirmTarget) {
        self.modal_stack
            .push(Box::new(modal::OpenLinkConfirmModal::new(target)));
    }

    /// Expand any collapsed `<details>` sections hiding the heading `fragment` names in the
    /// currently loaded document, then return its rendered-line index, if any.  Not a pure
    /// lookup: the expansion changes the layout, so call it once per jump, when the jump is
    /// meant.  Both the in-document `#anchor` path and the cross-file deep link resolve through
    /// here, so they can't drift.
    ///
    /// The matching rules are [`crate::document::ParsedDoc::heading_line`]'s.
    pub(super) fn reveal_heading_for_fragment(&mut self, fragment: &str) -> Option<usize> {
        if let Some(byte) = self.editor.parsed.heading_byte(fragment) {
            self.editor.expand_details_at_byte(byte);
        }
        self.editor.parsed.heading_line(fragment)
    }

    /// Scroll so `slug`'s heading sits at the viewport top, moving the cursor
    /// onto it in editing modes.  No-op for a slug not in the anchor table.
    pub(super) fn scroll_to_heading(&mut self, slug: &str, doc_height: usize, doc_width: usize) {
        let Some(line_idx) = self.reveal_heading_for_fragment(slug) else {
            return;
        };
        // So `NavigateBack` returns to the link.  Tagged `None`: a heading
        // jump isn't a footnote follow.
        self.record_in_doc_jump(None);
        self.scroll_to_rendered_line(line_idx, doc_height, doc_width);
    }

    /// Scroll so rendered line `line_idx` sits at the viewport top, moving the
    /// cursor to its first source byte in editing modes.  Records no nav
    /// history — callers push the origin first.
    pub(super) fn scroll_to_rendered_line(
        &mut self,
        line_idx: usize,
        doc_height: usize,
        doc_width: usize,
    ) {
        self.editor.scroll = self.editor.parsed.visual_rows_before(line_idx, doc_width);
        if self.editor.mode != Mode::Preview {
            if let Some(byte) = self
                .editor
                .parsed
                .source_map
                .original_byte_for_rendered_line(line_idx)
            {
                let char_offset = self.editor.buffer.rope().byte_to_char(byte);
                self.editor.cursor.offset = char_offset.min(self.editor.buffer.len_chars());
                self.editor.update_cursor_block();
                self.editor.ensure_cursor_visible(doc_height, doc_width);
            }
        }
        self.mark_scrolling();
    }

    /// Follow a footnote reference to its definition, recording the origin so
    /// the back-link returns here.  No-op for an undefined label.
    pub(super) fn follow_footnote_reference(
        &mut self,
        label: &str,
        doc_height: usize,
        doc_width: usize,
    ) {
        if let Some(&byte) = self.editor.parsed.details_footnote_bytes.get(label) {
            self.editor.expand_details_at_byte(byte);
        }
        let Some(&line_idx) = self.editor.parsed.footnote_anchors.get(label) else {
            return;
        };
        // Tagged so the definition's back-link recognizes *this* follow.
        self.record_in_doc_jump(Some(label.to_string()));
        self.scroll_to_rendered_line(line_idx, doc_height, doc_width);
    }

    /// Follow a footnote definition's back-link: to the exact spot the reader
    /// came from, or — if they scrolled here directly — to the footnote's first
    /// reference.
    pub(super) fn follow_footnote_back_link(
        &mut self,
        label: &str,
        doc_height: usize,
        doc_width: usize,
    ) {
        // Only when the top entry records following *this* footnote; an
        // unrelated jump on the stack would warp the reader elsewhere.
        let top_is_this_footnote = matches!(
            self.nav_back.last().map(|e| &e.dest),
            Some(NavDest::InDocument { footnote: Some(l) }) if l == label
        );
        if top_is_this_footnote {
            self.navigate_back(doc_height, doc_width);
            return;
        }
        if let Some(line_idx) = self.first_reference_line(label) {
            self.record_in_doc_jump(None);
            self.scroll_to_rendered_line(line_idx, doc_height, doc_width);
        }
    }

    /// Rendered-line index of the first `[^label]` reference — not the
    /// `[^label]:` definition — in the current buffer.
    fn first_reference_line(&self, label: &str) -> Option<usize> {
        let source = self.editor.buffer.contents();
        let needle = format!("[^{label}]");
        let mut from = 0;
        while let Some(rel) = source[from..].find(&needle) {
            let at = from + rel;
            let after = at + needle.len();
            if source.as_bytes().get(after) != Some(&b':') {
                return Some(
                    self.editor
                        .parsed
                        .source_map
                        .rendered_lines_for_byte(at)
                        .start,
                );
            }
            from = after;
        }
        None
    }

    /// Restore the cursor parked by [`App::new`] and park the viewport's vertical middle on it,
    /// re-centring for the first few frames while image decodes land and the row space settles.
    ///
    /// Runs from `prepare_viewport`, like [`Self::apply_startup_anchor`], and clears itself: a
    /// later frame must not yank a reader who has scrolled away.  Centering (rather than an
    /// `ensure_cursor_visible` nudge) is what keeps the cursor clear of both edges, so the
    /// `ensure_cursor_visible` calls that follow this in the same frame are no-ops and the restored
    /// scroll survives them.  A position within `height / 2` rows of the top clamps to the top,
    /// which is as close to centered as the document allows.
    ///
    /// The settle loop exists because a one-shot centre is computed in the wrong row space:
    /// [`crate::image::ImageCache::reserved_rows`] answers `None` — the `image_max_height` fallback
    /// — until a decode lands, and every figure then collapses to its real height.  Centred on
    /// frame 0 and never revisited, the viewport ended up past the *end* of the settled document,
    /// which paints nothing at all.
    ///
    /// An explicit `#section` on the command line outranks the remembered cursor: when a
    /// [`Self::startup_anchor`] is still pending — it is consumed just after this in the same frame
    /// — the restore is dropped entirely, so the anchor is not re-centred away on a later settle
    /// frame.
    pub(super) fn apply_pending_cursor_restore(&mut self, doc_height: usize, doc_width: usize) {
        let Some(mut pending) = self.pending_cursor_restore else {
            return;
        };
        if self.startup_anchor.is_some() {
            self.pending_cursor_restore = None;
            return;
        }
        // A file rewritten shorter can no longer hold the offset, so past end-of-file opens at the
        // top instead.  `==` is the valid end position, so the guard is `>`.
        if pending.offset > self.editor.buffer.len_chars() {
            self.pending_cursor_restore = None;
            return;
        }
        // Placed once; only the scroll is re-derived, so the loop doesn't re-run the cursor-block
        // bookkeeping (which re-arms the raw-reveal dwell) on every frame it stays armed.
        if self.editor.cursor.offset != pending.offset {
            self.editor.place_cursor(pending.offset);
        }
        self.editor
            .set_scroll_for_cursor_screen_row(doc_height / 2, doc_width);
        pending.frames_left = pending.frames_left.saturating_sub(1);
        self.pending_cursor_restore = if pending.frames_left > 0 && self.row_space_still_settling()
        {
            Some(pending)
        } else {
            None
        };
        self.needs_draw = true;
    }

    /// Whether any image or figure block is still reserving the `image_max_height` fallback instead
    /// of its real height, i.e. whether the row space the viewport is centred in can still change
    /// under it.
    ///
    /// A block with no cache entry counts: on the first frame the decodes have not been *requested*
    /// yet — `prepare_viewport` dispatches them after this — so "no entry" is the normal state of a
    /// document whose figures are about to land, not a settled one. A block that is never requested
    /// at all (it is outside the near-viewport decode window) keeps the loop armed, which is why
    /// the loop has a frame budget.
    fn row_space_still_settling(&self) -> bool {
        self.editor.parsed.image_blocks.iter().any(|b| {
            matches!(
                self.editor.images.status(&b.url),
                None | Some(crate::image::DecodeStatus::Pending)
            )
        })
    }

    /// Apply the `#section` the command line named (`edamame notes.md#setup`),
    /// then clear it so it happens once.
    ///
    /// Runs from the first frame's `prepare_viewport`, not `App::new`: the jump
    /// needs live document dimensions, which nothing knows until a frame is
    /// measured.  Records no nav entry — there is no earlier position to return
    /// to.  A section resolving to nothing is reported on the hint line.
    pub(super) fn apply_startup_anchor(&mut self, doc_height: usize, doc_width: usize) {
        let Some(fragment) = self.startup_anchor.take() else {
            return;
        };
        match self.reveal_heading_for_fragment(&fragment) {
            Some(line_idx) => self.scroll_to_rendered_line(line_idx, doc_height, doc_width),
            None => self.flash(
                format!("No section '#{fragment}' in this document"),
                MessageKind::Info,
            ),
        }
        self.needs_draw = true;
    }

    /// Push the current position onto `nav_back` and load `path`, clearing
    /// `nav_forward` (browser semantics).  Returns whether the load succeeded.
    pub(super) fn navigate_to_file(&mut self, path: PathBuf) -> bool {
        let entry = self.current_file_entry();
        if let Err(err) = self.load_file_into_editor(path.clone()) {
            tracing::warn!(target: "link", path = %path.display(), error = %err, "failed to load linked file");
            self.notify(
                load_failure_message(&path, self.base_dir(), &err),
                ModalKind::Error,
            );
            return false;
        }
        if let Some(e) = entry {
            self.nav_back.push(e);
        }
        self.nav_forward.clear();
        true
    }

    /// [`App::navigate_to_file`] plus the deep-link half: scroll to the heading
    /// `fragment` names once the file is loaded.
    ///
    /// Records *no* in-document history entry, unlike
    /// [`App::scroll_to_heading`]: `navigate_to_file` already pushed the origin
    /// as a file entry, so one `NavigateBack` returns to the link rather than to
    /// the top of a document the reader never saw.  A fragment naming no heading
    /// says so on the hint line rather than silently dropping half the link.
    ///
    /// The returned bool also says whether this call has taken ownership of the
    /// viewport: a caller that would otherwise re-assert cursor visibility (the
    /// dirty guard) must skip it on `true`, since a freshly loaded editor starts
    /// in `Mode::Preview`, where the jump moves `scroll` without the cursor and
    /// an `ensure_cursor_visible` drags the reader back to line 0.
    pub(super) fn navigate_to_file_at(
        &mut self,
        path: PathBuf,
        fragment: Option<String>,
        doc_height: usize,
        doc_width: usize,
    ) -> bool {
        if !self.navigate_to_file(path) {
            return false;
        }
        let Some(fragment) = fragment else {
            return true;
        };
        // The new editor was built at a default width; the anchor table and the
        // scroll arithmetic want the live one.
        self.editor.set_viewport_width(doc_width);
        match self.reveal_heading_for_fragment(&fragment) {
            Some(line_idx) => self.scroll_to_rendered_line(line_idx, doc_height, doc_width),
            None => self.flash(
                format!("No section '#{fragment}' in this document"),
                MessageKind::Info,
            ),
        }
        true
    }

    /// Build the `EditorState` for a document replacing the current one, wired
    /// to everything an editor needs from `App` and `Config`.
    ///
    /// Shared because the wiring has drifted twice — the encoder worker's
    /// `ResizeRequest` sender, and `cursor_blink` — each time invisibly until a
    /// *second* document was opened.  The two callers, a file off disk and an
    /// embedded manual page, differ only in where the `Buffer` came from.
    pub(super) fn editor_for_buffer(&self, buffer: Buffer) -> EditorState {
        let mut new_editor = EditorState::new_with_image_config(
            buffer,
            self.theme,
            self.config.editor.preserve_blank_lines,
            self.config.editor.visual_line_nav,
            self.config.images.max_height,
            self.config.images.max_width,
            self.capabilities
                .image_picker
                .as_ref()
                .map(|p| {
                    // ratatui-image 11 returns a `FontSize`; we carry a tuple.
                    let fs = p.font_size();
                    (fs.width, fs.height)
                })
                .unwrap_or((10, 20)),
        );
        // The sender lives on the App because the cache needing it is rebuilt
        // per document.  Without it `get_protocol_pair` returns `None` and
        // images decode fine but paint as placeholders forever.
        if let Some(tx) = self.resize_tx.clone() {
            new_editor.images.attach_resize_sender(tx);
        }
        // Everything else from `Config`, shared with `App::new` — including a
        // session `No` or persisted `Never`, which stays in effect here.
        super::configure_new_editor(
            &mut new_editor,
            &self.config,
            self.images_layout_enabled(),
            self.diagrams_layout_enabled(),
        );
        new_editor
    }

    /// Remember where the cursor sits in the file about to be replaced, so reopening it resumes
    /// there.  Called from [`Self::load_file_into_editor`] — the only place a switch can observe
    /// the outgoing cursor, since the swap replaces the editor wholesale — and from the tail of
    /// [`App::run`], where every quit path funnels.
    ///
    /// Three deliberate no-ops: the switch off, no file to reopen (a `--diff` review, an embedded
    /// manual page), and an unchanged position, which must not rewrite the machine file.
    ///
    /// Offset `0` *is* recorded, but only to *update* a file that already has an entry — a reader
    /// who scrolls back to the top wants to resume there next time.  A file with no entry left at
    /// the top earns none: an offset-`0` restore and no restore land in the same place, so a fresh
    /// entry would only spend a slot (and a `state.toml` write) on every file merely looked at.
    ///
    /// The write goes through `save_state_bookkeeping`, so a `--no-config` session records nothing
    /// — the same gate that suppresses `state.toml` everywhere else.
    pub(super) fn record_cursor_position(&mut self) {
        if !self.config.editor.remember_cursor {
            return;
        }
        let Some(path) = self.file_path.clone() else {
            return;
        };
        let offset = self.editor.cursor.offset;
        let key = cursor_key(&path);
        match self.state.cursor_for(&key) {
            Some(existing) if existing == offset => return,
            None if offset == 0 => return,
            _ => {}
        }
        self.state.remember_cursor(key, offset);
        self.save_state_bookkeeping("remembered cursor position");
    }

    pub(super) fn load_file_into_editor(&mut self, path: PathBuf) -> Result<()> {
        let buffer = Buffer::load_file(&path)?;
        // The document being left keeps its position; this is the last moment it is knowable.
        self.record_cursor_position();
        // Stamp the own-write filter from the bytes just read, so the inotify
        // event some backends synthesize on `open(2)` is suppressed.
        self.set_disk_hash(buffer.contents().as_bytes());
        self.editor = self.editor_for_buffer(buffer);
        self.file_path = Some(path.clone());
        // `open_doc` and `file_path` are mutually exclusive, and this is the
        // transition back to a real file.  Leaving it set would keep the status
        // bar naming a page the reader has left and — worse — keep `follow_link`
        // resolving relative links against the embedded manual.
        self.open_doc = None;
        self.view_state = EditorViewState::new();
        // The counterpart of `load_doc_into_editor`'s park: a vim session
        // suspended for a read-only document comes back with the next editable
        // one.
        self.sync_vim_suspension();
        // Marks the image cache dirty and re-evaluates the per-document media
        // prompts; a session answer already given is not re-asked.
        self.on_document_contents_swapped();
        // Best-effort: a failure leaves the user without external-edit prompts
        // on this file.
        if let Some(w) = self.watcher.as_mut() {
            if let Err(e) = w.watch(&path) {
                tracing::warn!(target: "watcher", path = %path.display(), error = %e, "watch swap failed");
            }
        }
        Ok(())
    }

    /// Snapshot the current position as a *file* nav entry, or `None` with no
    /// associated path — an entry we can't name can't be reloaded.
    pub(super) fn current_file_entry(&self) -> Option<NavEntry> {
        self.file_path.clone().map(|path| NavEntry {
            dest: NavDest::File(path),
            scroll: self.editor.scroll,
            cursor_offset: self.editor.cursor.offset,
            mode: self.editor.mode,
        })
    }

    /// Snapshot wherever we are now as the entry to return *to*.  Every site
    /// recording an origin before replacing the document goes through here
    /// rather than `current_file_entry`, which returns `None` for a pathless
    /// manual page and so loses the way back.
    pub(super) fn current_origin_entry(&self) -> Option<NavEntry> {
        if let Some(id) = self.open_doc {
            return Some(NavEntry {
                dest: NavDest::EmbeddedDoc(id),
                scroll: self.editor.scroll,
                cursor_offset: self.editor.cursor.offset,
                mode: self.editor.mode,
            });
        }
        self.current_file_entry()
    }

    /// Snapshot the current position as an *in-document* nav entry.  Needs no
    /// path, so jumps record history even in an unsaved `[No file]` buffer.
    /// `footnote` tags which footnote, if any, is being followed away from.
    pub(super) fn current_in_doc_entry(&self, footnote: Option<String>) -> NavEntry {
        NavEntry {
            dest: NavDest::InDocument { footnote },
            scroll: self.editor.scroll,
            cursor_offset: self.editor.cursor.offset,
            mode: self.editor.mode,
        }
    }

    /// The shared prelude for every in-document jump: push the current position
    /// onto `nav_back` and clear `nav_forward`.
    pub(super) fn record_in_doc_jump(&mut self, footnote: Option<String>) {
        self.nav_back.push(self.current_in_doc_entry(footnote));
        self.nav_forward.clear();
    }

    /// Pop `nav_back`, push the current state onto `nav_forward`, and load the
    /// popped destination.  Respects the dirty guard, as forward does.
    pub(super) fn navigate_back(&mut self, doc_height: usize, doc_width: usize) {
        let Some(dest) = self.nav_back.pop() else {
            return;
        };
        if let Some(target) = self.cross_file_dirty_target(&dest) {
            // Restored so Cancel is a true no-op.
            self.nav_back.push(dest);
            self.open_dirty_guard(target, None);
            return;
        }
        self.navigate_to_entry(dest, doc_height, doc_width, /*forward=*/ false);
    }

    pub(super) fn navigate_forward(&mut self, doc_height: usize, doc_width: usize) {
        let Some(dest) = self.nav_forward.pop() else {
            return;
        };
        if let Some(target) = self.cross_file_dirty_target(&dest) {
            self.nav_forward.push(dest);
            self.open_dirty_guard(target, None);
            return;
        }
        self.navigate_to_entry(dest, doc_height, doc_width, /*forward=*/ true);
    }

    /// The destination to guard on when restoring `dest` would leave a dirty
    /// buffer for a *different* document.  In-document and same-file restores
    /// lose no unsaved edits, so they bypass the guard.
    fn cross_file_dirty_target(&self, dest: &NavEntry) -> Option<NavPending> {
        if !self.editor.dirty {
            return None;
        }
        match &dest.dest {
            NavDest::File(path) if self.file_path.as_deref() != Some(path.as_path()) => {
                Some(NavPending::File(path.clone()))
            }
            NavDest::EmbeddedDoc(id) if self.open_doc != Some(*id) => Some(NavPending::Doc(*id)),
            _ => None,
        }
    }

    /// Shared back/forward dispatch: push the current state onto the opposite
    /// stack, then load `dest` and restore its scroll / cursor / mode.
    fn navigate_to_entry(
        &mut self,
        dest: NavEntry,
        doc_height: usize,
        doc_width: usize,
        forward: bool,
    ) {
        // Only a `File` naming a *different* file reloads; same-file and
        // `InDocument` entries restore in place.
        let reload_path = match &dest.dest {
            NavDest::File(path) if self.file_path.as_deref() != Some(path.as_path()) => {
                Some(path.clone())
            }
            _ => None,
        };
        // The same question for a manual page.
        let reload_doc = match &dest.dest {
            NavDest::EmbeddedDoc(id) if self.open_doc != Some(*id) => Some(*id),
            _ => None,
        };

        // A restore that reloads needs a file entry so the reverse navigation
        // reloads too; otherwise an in-document entry suffices and also works
        // for `[No file]`.
        let current = if reload_path.is_some() || reload_doc.is_some() {
            self.current_origin_entry()
        } else {
            Some(self.current_in_doc_entry(None))
        };

        if let Some(path) = reload_path {
            if let Err(err) = self.load_file_into_editor(path.clone()) {
                tracing::warn!(target: "link", path = %path.display(), error = %err, "nav load failed");
                self.notify(
                    load_failure_message(&path, self.base_dir(), &err),
                    ModalKind::Error,
                );
                return;
            }
        }
        if let Some(id) = reload_doc {
            self.load_doc_into_editor(id);
        }
        if let Some(e) = current {
            if forward {
                self.nav_back.push(e);
            } else {
                self.nav_forward.push(e);
            }
        }
        self.editor.scroll = dest.scroll.min(
            self.editor
                .total_visual_rows_for_mode(doc_width)
                .saturating_sub(1),
        );
        self.editor.cursor.offset = dest.cursor_offset.min(self.editor.buffer.len_chars());
        self.editor.mode = dest.mode;
        // An entry pushed before a mid-session vim toggle carries `Preview`,
        // which vim has no way back out of.
        super::leave_preview_under_vim(&self.config, &mut self.editor);
        self.editor.update_cursor_block();
        // Preview decouples scroll from the cursor, so the restored scroll is
        // authoritative there; elsewhere the cursor drives.
        if self.editor.mode != Mode::Preview {
            self.editor.ensure_cursor_visible(doc_height, doc_width);
        }
    }

    /// Show the `Save / Discard / Cancel` modal for a pending link-follow.  The
    /// deep link's `#fragment` has to be carried across the modal's lifetime, or
    /// answering it drops the reader at the top of the target document.
    pub(super) fn open_dirty_guard(&mut self, pending: NavPending, fragment: Option<String>) {
        let display = self
            .file_path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "current file".to_owned());
        self.modal_stack.push(Box::new(modal::DirtyGuardModal::new(
            &display, pending, fragment,
        )));
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;
    use crate::app::modal::{
        FiguresEnabledPromptModal, ImagesEnabledPromptModal, RemoteImagePromptModal,
    };
    use crate::app::test_utils::app_with_buffer;

    const H: usize = 20;
    const W: usize = 80;

    /// Write `contents` to a temp `.md` file; the handle is returned so the
    /// file outlives the navigation under test.
    fn md_file(contents: &str) -> (tempfile::NamedTempFile, PathBuf) {
        let mut f = tempfile::Builder::new()
            .suffix(".md")
            .tempfile()
            .expect("temp file");
        f.write_all(contents.as_bytes()).expect("write");
        f.flush().expect("flush");
        let path = f.path().to_path_buf();
        (f, path)
    }

    #[test]
    fn heading_anchor_jump_records_history_and_back_returns() {
        // The heading sits near the bottom, so the jump moves the scroll.
        let src =
            "Intro paragraph.\n\n".to_string() + &"filler\n\n".repeat(30) + "## Target\n\nEnd.\n";
        let mut app = app_with_buffer(&src, 0);
        assert_eq!(app.editor.scroll, 0);
        assert!(app.nav_back.is_empty());

        app.scroll_to_heading("target", H, W);
        let jumped = app.editor.scroll;
        assert!(jumped > 0, "jump should move the viewport");
        assert_eq!(app.nav_back.len(), 1, "jump should record one back entry");
        assert!(matches!(app.nav_back[0].dest, NavDest::InDocument { .. }));

        app.navigate_back(H, W);
        assert_eq!(
            app.editor.scroll, 0,
            "back should restore the origin scroll"
        );
        assert!(app.nav_back.is_empty());
        assert_eq!(app.nav_forward.len(), 1);

        app.navigate_forward(H, W);
        assert_eq!(
            app.editor.scroll, jumped,
            "forward should re-apply the jump"
        );
    }

    #[test]
    fn heading_anchor_inside_a_collapsed_section_opens_it() {
        let src = "Intro.\n\n".to_string()
            + &"filler\n\n".repeat(30)
            + "<details>\n<summary>More</summary>\n\n## Inner\n\nText.\n\n</details>\n";
        let mut app = app_with_buffer(&src, 0);
        assert!(app.editor.parsed.details[0].collapsed);
        app.scroll_to_heading("inner", H, W);
        assert!(!app.editor.parsed.details[0].collapsed);
        let line = app.editor.parsed.heading_line("inner").expect("anchored");
        assert_eq!(
            app.editor.scroll,
            app.editor.parsed.visual_rows_before(line, W),
            "the heading itself is at the top, not its section's summary"
        );
    }

    #[test]
    fn footnote_definition_inside_a_collapsed_section_opens_it() {
        let src = "Intro[^n].\n\n".to_string()
            + &"filler\n\n".repeat(30)
            + "<details>\n\n[^n]: Note.\n\n</details>\n";
        let mut app = app_with_buffer(&src, 0);
        assert!(app.editor.parsed.details[0].collapsed);
        app.follow_footnote_reference("n", H, W);
        assert!(!app.editor.parsed.details[0].collapsed);
        assert!(app.editor.scroll > 0);
    }

    #[test]
    fn footnote_reference_follow_jumps_to_definition_and_back_returns() {
        let src = "Intro[^1] text.\n\n".to_string()
            + &"filler\n\n".repeat(30)
            + "[^1]: The definition.\n";
        let mut app = app_with_buffer(&src, 0);
        assert_eq!(app.editor.scroll, 0);

        app.follow_footnote_reference("1", H, W);
        let jumped = app.editor.scroll;
        assert!(jumped > 0, "follow should scroll to the definition");
        assert_eq!(app.nav_back.len(), 1);
        assert!(matches!(app.nav_back[0].dest, NavDest::InDocument { .. }));

        app.follow_footnote_back_link("1", H, W);
        assert_eq!(
            app.editor.scroll, 0,
            "back-link should return to the reference"
        );
    }

    #[test]
    fn footnote_back_link_falls_back_to_first_reference_when_no_origin() {
        // Reached by scrolling, not by following, so there is no in-document
        // origin and the back-link falls back to the first reference.
        let src = "Intro[^1] text.\n\n".to_string()
            + &"filler\n\n".repeat(30)
            + "[^1]: The definition.\n";
        let mut app = app_with_buffer(&src, 0);
        app.editor.scroll = app.editor.total_visual_rows_for_mode(W).saturating_sub(1);
        assert!(app.nav_back.is_empty());

        app.follow_footnote_back_link("1", H, W);
        assert_eq!(
            app.editor.scroll, 0,
            "fallback should jump to the first reference near the top"
        );
        assert_eq!(app.nav_back.len(), 1, "fallback records its own origin");
    }

    #[test]
    fn back_link_ignores_unrelated_heading_jump_on_stack() {
        // The heading jump on the stack top must not be consumed: the back-link
        // falls back to the footnote's first reference instead.
        let src = "Ref[^1] here.\n\n## Section\n\n".to_string()
            + &"filler\n\n".repeat(30)
            + "[^1]: The definition.\n";
        let mut app = app_with_buffer(&src, 0);
        app.scroll_to_heading("section", H, W);
        let heading_scroll = app.editor.scroll;
        assert_eq!(app.nav_back.len(), 1);

        app.follow_footnote_back_link("1", H, W);
        // The bug — consuming the heading entry via `navigate_back` — would pop
        // to len 1 and push forward instead.
        assert_eq!(
            app.nav_back.len(),
            2,
            "heading entry retained; back-link recorded its own origin"
        );
        assert!(
            app.nav_forward.is_empty(),
            "fallback must not consume the heading entry into nav_forward"
        );
        let _ = heading_scroll;
    }

    #[test]
    fn resolve_link_at_cursor_classifies_footnote_reference() {
        let src = "Body[^1] more.\n\n[^1]: def.\n";
        let mut app = app_with_buffer(src, 0);
        let at = src.find("[^1]").unwrap() + 1;
        app.editor.cursor.offset = app.editor.buffer.rope().byte_to_char(at);
        assert_eq!(
            app.resolve_link_at_cursor(),
            Some(LinkTarget::Footnote("1".into()))
        );
    }

    #[test]
    fn in_document_back_skips_dirty_guard() {
        // No file switch means no data loss, so no guard.
        let src = "Top.\n\n".to_string() + &"filler\n\n".repeat(30) + "## Here\n\nEnd.\n";
        let mut app = app_with_buffer(&src, 0);
        app.scroll_to_heading("here", H, W);
        assert_eq!(app.nav_back.len(), 1);
        assert!(matches!(app.nav_back[0].dest, NavDest::InDocument { .. }));
        app.editor.dirty = true;

        // `App::new` may have seeded a startup modal, so compare counts.
        let modals_before = app.modal_stack.len();
        app.navigate_back(H, W);
        assert_eq!(
            app.modal_stack.len(),
            modals_before,
            "in-document back must not raise the dirty guard"
        );
        assert_eq!(app.editor.scroll, 0);
    }

    // ── Per-document media prompts (issue #30) ────────────────────────────

    /// Issue #38: the link classified as a non-Markdown local file — its
    /// "extension" was `md#section` — and went to the OS opener, which failed.
    #[test]
    fn a_deep_link_opens_the_file_in_editor_and_lands_on_the_section() {
        let target_src =
            "# Top\n\n".to_string() + &"filler\n\n".repeat(30) + "## Deep Section\n\nEnd.\n";
        let (_f, path) = md_file(&target_src);
        let mut app = app_with_buffer("Link here.\n", 0);

        let url = format!("{}#deep-section", path.display());
        app.follow_link(LinkTarget::parse(&url, None), H, W);

        assert_eq!(
            app.file_path.as_deref(),
            Some(path.as_path()),
            "the link must load in-editor, not hand off to the OS opener"
        );
        assert!(
            app.editor.scroll > 0,
            "the fragment must scroll to its heading, not stay at the top"
        );
    }

    /// The fragment has to survive the guard's close callback, which used to
    /// re-assert cursor visibility on the new document — and, a fresh editor
    /// starting in `Mode::Preview` at byte 0, scrolled straight off the section.
    /// Driven through `dispatch_modal_key` so the button routing is covered.
    #[test]
    fn a_deep_link_answered_through_the_dirty_guard_still_lands_on_the_section() {
        for (button, keys) in [
            ("Discard", vec![KeyCode::Right, KeyCode::Enter]),
            ("Save", vec![KeyCode::Enter]),
        ] {
            let target_src =
                "# Top\n\n".to_string() + &"filler\n\n".repeat(30) + "## Deep Section\n\nEnd.\n";
            let (_f, path) = md_file(&target_src);
            let (_origin_f, origin) = md_file("Link here.\n");

            // The Save arm branches on the buffer having a path; without one
            // it detours through the Save-as modal.
            let mut app = app_with_buffer("Link here.\n", 0);
            app.load_file_into_editor(origin.clone())
                .expect("load origin");
            app.editor.dirty = true;
            app.last_doc_height = H;
            app.last_doc_width = W;

            let url = format!("{}#deep-section", path.display());
            app.follow_link(LinkTarget::parse(&url, None), H, W);
            assert!(
                app.modal_stack.contains::<modal::DirtyGuardModal>(),
                "{button}: a dirty buffer must route the deep link through the guard"
            );
            assert_eq!(
                app.file_path.as_deref(),
                Some(origin.as_path()),
                "{button}: the guard must not navigate before it is answered"
            );

            for code in keys {
                app.dispatch_modal_key(KeyEvent::new(code, KeyModifiers::NONE), H, W);
            }

            assert!(
                !app.modal_stack.contains::<modal::DirtyGuardModal>(),
                "{button}: answering the guard closes it"
            );
            assert_eq!(
                app.file_path.as_deref(),
                Some(path.as_path()),
                "{button}: the pending destination must load"
            );
            assert!(
                app.editor.scroll > 0,
                "{button}: the fragment must survive the guard — landed at the top instead"
            );
            assert_eq!(
                app.reveal_heading_for_fragment("deep-section")
                    .map(|l| app.editor.parsed.visual_rows_before(l, W)),
                Some(app.editor.scroll),
                "{button}: the viewport must sit on the linked heading"
            );
        }
    }

    #[test]
    fn a_deep_link_records_one_file_entry_so_back_returns_to_the_link() {
        let target_src = "# Top\n\n".to_string() + &"filler\n\n".repeat(30) + "## Deep\n";
        let (_f, path) = md_file(&target_src);
        let (_origin_f, origin) = md_file("Link here.\n");
        let mut app = app_with_buffer("Link here.\n", 0);
        app.file_path = Some(origin.clone());

        let url = format!("{}#deep", path.display());
        app.follow_link(LinkTarget::parse(&url, None), H, W);
        assert_eq!(
            app.nav_back.len(),
            1,
            "the jump within the freshly-loaded document must not record a second entry"
        );

        app.navigate_back(H, W);
        assert_eq!(app.file_path.as_deref(), Some(origin.as_path()));
    }

    /// The text of the notice on top of the modal stack, if one is.
    fn top_notice(app: &mut App) -> Option<String> {
        app.modal_stack
            .top_mut()
            .and_then(|m| m.as_any().downcast_ref::<modal::NoticeModal>())
            .map(|n| n.text().to_owned())
    }

    /// Not even to the OS opener, which on Windows would connect to the server.
    #[test]
    fn a_link_to_another_computer_is_refused_with_a_notice() {
        let mut app = app_with_buffer("Link here.\n", 0);
        app.follow_link(LinkTarget::parse("//server/share/a.md", None), H, W);
        assert_eq!(
            top_notice(&mut app).as_deref(),
            Some("Not opened: //server/share/a.md is a network or device path")
        );
    }

    /// Issue #120: a scheme outside the allowlist is confirmed, showing the URL, before the
    /// OS opener sees it; a web or mail link opens directly.
    #[test]
    fn a_link_with_an_unlisted_scheme_asks_before_opening() {
        let mut app = app_with_buffer("Link here.\n", 0);
        let before = app.modal_stack.len();
        // A test `App` has no event channel, so `spawn_open_worker` launches nothing.
        for url in ["https://example.com", "mailto:a@b.c"] {
            app.follow_link(LinkTarget::parse(url, None), H, W);
            assert_eq!(app.modal_stack.len(), before, "{url} opens without asking");
        }

        app.follow_link(LinkTarget::parse("smb://host/share", None), H, W);
        let shown = app
            .modal_stack
            .top_mut()
            .and_then(|m| m.as_any().downcast_ref::<modal::OpenLinkConfirmModal>())
            .map(|m| m.target().clone());
        assert_eq!(
            shown,
            Some(modal::ConfirmTarget::Url("smb://host/share".to_owned()))
        );
    }

    /// Issue #120: a local file that isn't Markdown asks first unless both its name and its
    /// bytes say it is a raster image, so an executable can't pass as one by its name.
    #[test]
    fn a_local_file_asks_before_opening_unless_it_is_an_image() {
        const PNG_HEAD: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        let dir = tempfile::tempdir().expect("temp dir");
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).expect("write");
            path
        };
        let photo = write("photo.PNG", PNG_HEAD);
        let script = write("run.sh", b"#!/bin/sh\n");
        let disguised = write("run.png", b"#!/bin/sh\n");
        let svg = write("pic.svg", b"<svg xmlns='http://www.w3.org/2000/svg'/>");
        let folder = dir.path().join("folder.png");
        std::fs::create_dir(&folder).expect("dir");

        let mut app = app_with_buffer("Link here.\n", 0);
        let before = app.modal_stack.len();
        app.follow_link(LinkTarget::parse(&photo.to_string_lossy(), None), H, W);
        assert_eq!(
            app.modal_stack.len(),
            before,
            "an image opens without asking"
        );

        for path in [script, disguised, svg, folder] {
            app.follow_link(LinkTarget::parse(&path.to_string_lossy(), None), H, W);
            let shown = app
                .modal_stack
                .top_mut()
                .and_then(|m| m.as_any().downcast_ref::<modal::OpenLinkConfirmModal>())
                .map(|m| m.target().clone());
            assert_eq!(
                shown,
                Some(modal::ConfirmTarget::File(path.clone())),
                "{}",
                path.display()
            );
            app.modal_stack.pop();
        }
    }

    /// An extensionless link to a Markdown file went to the OS opener, whose
    /// only report was `xdg-open`'s exit status.
    #[test]
    fn a_link_to_a_missing_file_says_so_and_suggests_the_markdown_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("docs")).expect("mkdir");
        std::fs::write(dir.path().join("docs/page.md"), "# Page\n").expect("write");
        let origin = dir.path().join("index.md");
        std::fs::write(&origin, "Link here.\n").expect("write");
        let mut app = app_with_buffer("Link here.\n", 0);
        app.load_file_into_editor(origin.clone())
            .expect("load origin");

        app.follow_link(LinkTarget::parse("docs/page", origin.parent()), H, W);

        assert_eq!(
            top_notice(&mut app).as_deref(),
            Some("File not found: docs/page (did you mean docs/page.md?)")
        );
        assert_eq!(app.file_path.as_deref(), Some(origin.as_path()));
    }

    /// A missing Markdown target used to fail silently: the load error was
    /// only logged.  It must not route through the dirty guard either.
    #[test]
    fn a_link_to_a_missing_markdown_file_says_so_without_the_dirty_guard() {
        let dir = tempfile::tempdir().expect("temp dir");
        let origin = dir.path().join("index.md");
        std::fs::write(&origin, "Link here.\n").expect("write");
        let mut app = app_with_buffer("Link here.\n", 0);
        app.load_file_into_editor(origin.clone())
            .expect("load origin");
        app.editor.dirty = true;

        app.follow_link(LinkTarget::parse("gone.md", origin.parent()), H, W);

        assert!(!app.modal_stack.contains::<modal::DirtyGuardModal>());
        assert_eq!(
            top_notice(&mut app).as_deref(),
            Some("File not found: gone.md")
        );
        assert_eq!(app.file_path.as_deref(), Some(origin.as_path()));
        assert!(app.nav_back.is_empty());
    }

    #[test]
    fn a_link_to_an_unreadable_markdown_file_reports_the_load_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = dir.path().join("binary.md");
        std::fs::write(&target, [0xff, 0xfe, 0x00]).expect("write");
        let origin = dir.path().join("index.md");
        std::fs::write(&origin, "Link here.\n").expect("write");
        let mut app = app_with_buffer("Link here.\n", 0);
        app.load_file_into_editor(origin.clone())
            .expect("load origin");

        app.follow_link(LinkTarget::parse("binary.md", origin.parent()), H, W);

        assert_eq!(
            top_notice(&mut app).as_deref(),
            Some("Can't open binary.md: stream did not contain valid UTF-8")
        );
        assert_eq!(app.file_path.as_deref(), Some(origin.as_path()));
    }

    /// Back / forward reloads a file the reader saw earlier, which may have
    /// gone since; that failure used to be only logged.
    #[test]
    fn going_back_to_a_deleted_file_says_it_cannot_open_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = dir.path().join("first.md");
        let second = dir.path().join("second.md");
        std::fs::write(&first, "# First\n").expect("write");
        std::fs::write(&second, "# Second\n").expect("write");
        let mut app = app_with_buffer("", 0);
        app.load_file_into_editor(first.clone())
            .expect("load first");
        assert!(app.navigate_to_file(second.clone()));
        std::fs::remove_file(&first).expect("remove");

        app.navigate_back(H, W);

        let notice = top_notice(&mut app).expect("a failed restore must be reported");
        assert!(notice.starts_with("Can't open first.md: "), "{notice}");
        assert_eq!(app.file_path.as_deref(), Some(second.as_path()));
    }

    #[test]
    fn missing_link_target_message_shows_outside_paths_whole_and_hints_only_when_apt() {
        let dir = tempfile::tempdir().expect("temp dir");
        let base = dir.path().join("sub");
        let outside = dir.path().join("elsewhere");
        assert_eq!(
            missing_link_target_message(&outside, Some(&base)),
            format!("File not found: {}", outside.display()),
            "a target outside the document's folder is shown in full, with no hint \
             when no Markdown file sits beside it"
        );
        std::fs::write(dir.path().join("notes.txt.md"), "").expect("write");
        assert_eq!(
            missing_link_target_message(&dir.path().join("notes.txt"), Some(dir.path())),
            "File not found: notes.txt",
            "a target that already has an extension gets no hint"
        );
    }

    #[test]
    fn a_deep_link_whose_section_is_missing_opens_the_file_and_says_so() {
        let (_f, path) = md_file("# Top\n\nProse.\n");
        let mut app = app_with_buffer("Link here.\n", 0);

        let url = format!("{}#no-such-section", path.display());
        app.follow_link(LinkTarget::parse(&url, None), H, W);

        assert_eq!(app.file_path.as_deref(), Some(path.as_path()));
        assert_eq!(app.editor.scroll, 0);
        assert!(
            app.transient
                .as_ref()
                .is_some_and(|m| m.text.contains("no-such-section")),
            "a fragment that resolves to nothing must be reported, not silently dropped"
        );
    }

    /// Only the GFM slug resolves: accepting a hand-written `#Getting Started`
    /// would bless a fragment every other renderer rejects, and the author would
    /// ship the broken link without ever seeing it fail here.
    #[test]
    fn only_the_gfm_slug_resolves_a_fragment() {
        let src = "Intro.\n\n".to_string() + &"filler\n\n".repeat(30) + "## Getting Started\n";
        let mut app = app_with_buffer(&src, 0);

        for near_miss in [
            "Getting Started",
            "Getting-Started",
            "getting started",
            "getting%20started",
        ] {
            app.editor.scroll = 0;
            app.scroll_to_heading(near_miss, H, W);
            assert_eq!(
                app.editor.scroll, 0,
                "'{near_miss}' is not the slug and must not resolve"
            );
        }

        app.scroll_to_heading("getting-started", H, W);
        assert!(app.editor.scroll > 0, "the slug itself must resolve");
    }

    /// A non-ASCII heading resolves by its slug as written and percent-encoded,
    /// the form a link copied from GitHub or a browser carries.
    #[test]
    fn a_percent_encoded_fragment_resolves_a_non_ascii_heading() {
        let src = "Intro.\n\n".to_string() + &"filler\n\n".repeat(30) + "## 日本語 見出し\n";
        let mut app = app_with_buffer(&src, 0);
        for fragment in [
            "日本語-見出し",
            "%E6%97%A5%E6%9C%AC%E8%AA%9E-%E8%A6%8B%E5%87%BA%E3%81%97",
        ] {
            app.editor.scroll = 0;
            app.scroll_to_heading(fragment, H, W);
            assert!(app.editor.scroll > 0, "'{fragment}' must resolve");
        }
    }

    /// `#` goes to the top as in a browser, not to a heading whose slug is empty,
    /// and Back returns to where the link was followed.
    #[test]
    fn an_empty_anchor_goes_to_the_top() {
        let src = "Intro.\n\n".to_string() + &"filler\n\n".repeat(30) + "## !!!\n\nEnd.\n";
        let mut app = app_with_buffer(&src, 0);
        app.editor.scroll = 20;
        app.follow_link(LinkTarget::Anchor(String::new()), H, W);
        assert_eq!(app.editor.scroll, 0);
        app.navigate_back(H, W);
        assert_eq!(app.editor.scroll, 20);
    }

    #[test]
    fn a_startup_anchor_lands_on_its_section_once() {
        let src = "Intro.\n\n".to_string() + &"filler\n\n".repeat(30) + "## Setup\n\nEnd.\n";
        let mut app = app_with_buffer(&src, 0);
        app.startup_anchor = Some("setup".to_owned());

        app.apply_startup_anchor(H, W);
        let landed = app.editor.scroll;
        assert!(landed > 0, "the named section should be scrolled to");
        assert!(
            app.nav_back.is_empty(),
            "there is no earlier position in the session to go back to"
        );
        assert_eq!(app.startup_anchor, None, "the jump happens once");

        // A later frame must not re-apply it; the reader may have scrolled away.
        app.editor.scroll = 0;
        app.apply_startup_anchor(H, W);
        assert_eq!(app.editor.scroll, 0);
    }

    #[test]
    fn a_startup_anchor_naming_no_heading_says_so() {
        let mut app = app_with_buffer("# Top\n\nProse.\n", 0);
        app.startup_anchor = Some("nowhere".to_owned());

        app.apply_startup_anchor(H, W);

        assert_eq!(app.editor.scroll, 0);
        assert!(app
            .transient
            .as_ref()
            .is_some_and(|m| m.text.contains("nowhere")));
    }

    #[test]
    fn navigating_to_a_document_with_images_queues_the_images_prompt() {
        // The session starts with no images, so no prompt was queued.
        let mut app = app_with_buffer("Just prose.\n", 0);
        assert_eq!(app.config.images.enabled, crate::config::ImagesEnabled::Ask);
        assert_eq!(app.session_images_enabled, None);
        assert!(!app.modal_stack.contains::<ImagesEnabledPromptModal>());
        assert!(
            !app.effective_images_enabled(),
            "no answer yet means no decoding"
        );

        let (_f, path) = md_file("![a](img.png)\n");
        app.navigate_to_file(path);

        assert!(
            app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "the linked document's images must raise the prompt that enables them"
        );
    }

    #[test]
    fn an_image_appearing_mid_session_queues_the_images_prompt() {
        // A document opened *without* images leaves the ask gate unset; an
        // image that appears afterwards — a pasted screenshot, or typed
        // `![](…)` — must raise the prompt the on-load path would have,
        // or `effective_images_enabled` stays false and it never decodes.
        let mut app = app_with_buffer("Just prose.\n", 0);
        crate::app::test_utils::close_startup_modals(&mut app);
        assert_eq!(app.session_images_enabled, None);
        assert!(!app.modal_stack.contains::<ImagesEnabledPromptModal>());

        app.editor.buffer.insert(0, "![x](img.png)\n\n");
        app.editor.set_viewport_width(80);
        app.editor.refresh_parsed();
        app.dispatch_visible_image_decodes(0, 20);

        assert!(
            app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "an in-view image with the ask gate open must queue the prompt"
        );
    }

    #[test]
    fn the_mid_session_images_prompt_waits_for_typing_to_pause() {
        // A prompt opening mid-burst would take the next keystrokes as its answers — bare `n`
        // declines for the session — so it is held until typing pauses, with its due time
        // parked for the run loop to wake on.
        use crate::app::image_dispatch::IMAGES_PROMPT_TYPING_PAUSE;
        let mut app = app_with_buffer("Just prose.\n", 0);
        crate::app::test_utils::close_startup_modals(&mut app);
        app.editor.buffer.insert(0, "![x](img.png)\n\n");
        app.editor.set_viewport_width(80);
        app.editor.refresh_parsed();
        let typed_at = std::time::Instant::now();
        app.last_editor_key_at = Some(typed_at);
        app.dispatch_visible_image_decodes(0, 20);
        assert!(
            !app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "no prompt while typing"
        );
        assert_eq!(
            app.images_prompt_due,
            Some(typed_at + IMAGES_PROMPT_TYPING_PAUSE)
        );

        app.last_editor_key_at = Some(typed_at - IMAGES_PROMPT_TYPING_PAUSE);
        app.dispatch_visible_image_decodes(0, 20);
        assert!(
            app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "the prompt opens once typing has paused"
        );
        assert_eq!(app.images_prompt_due, None);
    }

    #[test]
    fn the_mid_session_images_prompt_waits_for_an_open_modal_to_close() {
        // Typing in a modal doesn't reset the editor's typing clock, so a prompt raised over,
        // say, the command palette would take the query's `n` / `y` / Space as its answers.
        let mut app = app_with_buffer("Just prose.\n", 0);
        crate::app::test_utils::close_startup_modals(&mut app);
        app.editor.buffer.insert(0, "![x](img.png)\n\n");
        app.editor.set_viewport_width(80);
        app.editor.refresh_parsed();
        app.dispatch_action(crate::config::Action::ShowCommandPalette, 20, 80);
        assert_eq!(app.modal_stack.len(), 1, "the palette is open");
        app.dispatch_visible_image_decodes(0, 20);
        assert!(!app.modal_stack.contains::<ImagesEnabledPromptModal>());
        assert_eq!(app.images_prompt_due, None, "closing the modal redraws");

        app.dispatch_modal_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), 20, 80);
        assert!(app.modal_stack.is_empty());
        app.dispatch_visible_image_decodes(0, 20);
        assert!(app.modal_stack.contains::<ImagesEnabledPromptModal>());
    }

    #[test]
    fn an_answered_images_prompt_parks_no_wakeup() {
        // Every edit would otherwise schedule a wake-up for a prompt the gate then refuses.
        let mut app = app_with_buffer("![x](img.png)\n", 0);
        app.session_images_enabled = Some(true);
        app.editor.set_viewport_width(80);
        app.editor.refresh_parsed();
        app.last_editor_key_at = Some(std::time::Instant::now());
        app.dispatch_visible_image_decodes(0, 20);
        assert_eq!(app.images_prompt_due, None);
    }

    #[test]
    fn dismissing_the_images_prompt_does_not_invite_it_back() {
        // The mid-session queue runs on every frame, so a dismissal that
        // left the ask gate open would raise the prompt again on the very
        // next one and the user could never get rid of it: Escape records
        // the same session answer `No` does, which is what closes the gate.
        let mut app = app_with_buffer("Just prose.\n", 0);
        crate::app::test_utils::close_startup_modals(&mut app);
        app.editor.buffer.insert(0, "![x](img.png)\n\n");
        app.editor.set_viewport_width(80);
        app.editor.refresh_parsed();
        app.dispatch_visible_image_decodes(0, 20);
        assert!(app.modal_stack.contains::<ImagesEnabledPromptModal>());

        app.dispatch_modal_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), 20, 80);
        assert!(
            !app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "Escape dismisses the prompt"
        );

        app.dispatch_visible_image_decodes(0, 20);
        assert!(
            !app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "a dismissed prompt must not be re-queued by the next frame"
        );
    }

    #[test]
    fn navigating_to_a_document_with_a_diagram_queues_the_diagrams_prompt() {
        let mut app = app_with_buffer("Just prose.\n", 0);
        let (_f, path) = md_file("```mermaid\ngraph TD;\n```\n");
        app.navigate_to_file(path);
        assert!(app.modal_stack.contains::<FiguresEnabledPromptModal>());
        assert!(
            !app.modal_stack.contains::<ImagesEnabledPromptModal>(),
            "a diagram-only document must not raise the images prompt"
        );
    }

    #[test]
    fn navigating_to_a_document_with_a_remote_image_queues_the_remote_prompt() {
        let mut app = app_with_buffer("Just prose.\n", 0);
        let (_f, path) = md_file("![a](https://example.com/a.png)\n");
        app.navigate_to_file(path);
        assert!(app.modal_stack.contains::<RemoteImagePromptModal>());
        // Images on top of remote, mirroring the startup push order.
        assert!(app.modal_stack.contains::<ImagesEnabledPromptModal>());
    }

    #[test]
    fn a_session_answer_is_not_re_asked_after_navigation() {
        let mut app = app_with_buffer("![a](img.png)\n", 0);
        app.modal_stack.remove_first::<ImagesEnabledPromptModal>();
        app.session_images_enabled = Some(true);
        app.session_diagrams_enabled = Some(true);

        let (_f, path) = md_file("![b](other.png)\n\n```mermaid\ngraph TD;\n```\n");
        app.navigate_to_file(path);

        assert!(!app.modal_stack.contains::<ImagesEnabledPromptModal>());
        assert!(!app.modal_stack.contains::<FiguresEnabledPromptModal>());
        assert!(
            app.effective_images_enabled(),
            "the session answer carries into the new document"
        );
    }

    #[test]
    fn a_session_decline_is_not_re_asked_after_navigation() {
        let mut app = app_with_buffer("![a](img.png)\n", 0);
        app.modal_stack.remove_first::<ImagesEnabledPromptModal>();
        app.session_images_enabled = Some(false);
        app.session_diagrams_enabled = Some(false);
        app.session_remote_declined = true;

        let (_f, path) = md_file("![b](https://example.com/b.png)\n\n```mermaid\ngraph TD;\n```\n");
        app.navigate_to_file(path);

        assert!(!app.modal_stack.contains::<ImagesEnabledPromptModal>());
        assert!(!app.modal_stack.contains::<FiguresEnabledPromptModal>());
        assert!(!app.modal_stack.contains::<RemoteImagePromptModal>());
        assert!(!app.effective_images_enabled());
        assert!(
            !app.editor.images_enabled,
            "a declined session keeps the new document's image rows collapsed"
        );
    }

    #[test]
    fn an_indexed_terminal_is_not_prompted_by_navigation() {
        // `App::new` suppresses all three prompts below truecolor, where
        // `media_renderable` refuses to decode anyway; navigation owes the same
        // suppression.
        use crate::config::{Config, KeyBindingOverrides, State, Theme};
        use crate::terminal::{Capabilities, ColorDepth};

        let caps = Capabilities {
            color_depth: ColorDepth::Ansi256,
            ..Capabilities::minimal()
        };
        let mut config = Config::default();
        config.editor.show_welcome = false;
        // With no version recorded, the post-upgrade notice would otherwise open
        // over the document this test navigates.
        let state = State {
            last_version_seen: crate::app::update_check::INSTALLED_VERSION.to_owned(),
            ..State::default()
        };
        let mut app = App::new(
            config,
            state,
            KeyBindingOverrides::default(),
            (&Theme::default()).into(),
            None,
            caps,
            Vec::new(),
        )
        .expect("build app");
        assert!(!app.media_renderable());

        let (_f, path) = md_file("![a](https://example.com/a.png)\n\n```mermaid\ngraph TD;\n```\n");
        app.navigate_to_file(path);

        assert!(!app.modal_stack.contains::<ImagesEnabledPromptModal>());
        assert!(!app.modal_stack.contains::<FiguresEnabledPromptModal>());
        assert!(!app.modal_stack.contains::<RemoteImagePromptModal>());
    }

    #[test]
    fn navigation_carries_the_cursor_blink_setting_to_the_new_document() {
        // Drift regression: `App::new` applied `cursor_blink` and the navigation
        // path didn't, so following a link resumed blinking.
        let mut app = app_with_buffer("Just prose.\n", 0);
        app.config.editor.cursor_blink = false;
        let (_f, path) = md_file("More prose.\n");
        app.navigate_to_file(path);
        assert!(
            !app.editor.cursor_blink.is_blinking(),
            "the new document must honor the configured blink setting",
        );
    }

    #[test]
    fn reconfiguring_an_existing_editor_picks_up_every_config_field() {
        // The post-`$EDITOR` config reload hands `configure_new_editor` an
        // already-configured editor, so every field must be re-applied, not
        // merely defaulted.  The reload used to live-apply only the theme and
        // keymap, so hand-editing `syntax_highlighting`, `big_h1`,
        // `cursor_blink` or `row_striping` did nothing until the next launch
        // while the flash still said "Configuration updated".  Driving the real
        // reload needs a live `$EDITOR`, so the invariant is pinned here.
        let mut app = app_with_buffer(
            "```rust
fn main() {}
```
",
            0,
        );
        app.editor.set_syntax_highlighting(false);
        app.editor.set_big_h1(false);
        app.editor.set_row_striping(false);
        assert!(app.editor.cursor_blink.is_blinking());

        // Stands in for the user's hand-edit of `config.toml`.
        app.config.editor.syntax_highlighting = true;
        app.config.editor.big_h1 = true;
        app.config.table.row_striping = true;
        app.config.editor.cursor_blink = false;

        let (images_on, diagrams_on) = (app.images_layout_enabled(), app.diagrams_layout_enabled());
        crate::app::configure_new_editor(&mut app.editor, &app.config, images_on, diagrams_on);

        assert!(app.editor.syntax_highlighting, "syntax_highlighting stale");
        assert!(app.editor.big_h1, "big_h1 stale");
        assert!(app.editor.row_striping, "row_striping stale");
        assert!(!app.editor.cursor_blink.is_blinking(), "cursor_blink stale");
    }

    #[test]
    fn navigation_carries_the_encoder_sender_to_the_new_document() {
        // The paint half needs `ImageCache::resize_tx`, and the cache is rebuilt
        // per document: attaching it only in `spawn_event_threads` left every
        // later document painting placeholders over images that decoded fine.
        let mut app = app_with_buffer("![a](img.png)\n", 0);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.editor.images.attach_resize_sender(tx.clone());
        app.resize_tx = Some(tx);
        assert!(app.editor.images.has_resize_sender());

        let (_f, path) = md_file("![b](other.png)\n");
        app.navigate_to_file(path);

        assert!(
            app.editor.images.has_resize_sender(),
            "a document opened mid-session must be able to encode its images",
        );
    }

    #[test]
    fn navigation_dispatches_decodes_for_the_new_documents_images() {
        // An answer already given must also reach the new document's decode
        // dispatch, which reads `session_*` off the App and the URLs off the
        // freshly built `EditorState`.  A local path keeps the worker offline.
        let mut app = app_with_buffer("Just prose.\n", 0);
        app.session_images_enabled = Some(true);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.app_tx = Some(tx);

        let (_f, path) = md_file("![a](img.png)\n");
        app.navigate_to_file(path);
        app.editor.refresh_parsed();
        app.dispatch_visible_image_decodes(0, 20);

        let url = app.editor.parsed.image_blocks[0].url.clone();
        assert!(
            app.editor.images.status(&url).is_some(),
            "the new document's image must be requested, not left untracked",
        );
    }

    #[test]
    fn images_below_the_dispatch_window_are_not_requested_yet() {
        // Dispatch is viewport-limited.  Pinned because from the outside this
        // looks identical to a broken prompt: open a long document, see no
        // image, conclude nothing works.
        let mut app = app_with_buffer("Just prose.\n", 0);
        app.session_images_enabled = Some(true);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.app_tx = Some(tx);

        let filler = "text\n\n".repeat(200);
        let (_f, path) = md_file(&format!("{filler}![a](img.png)\n"));
        app.navigate_to_file(path);
        app.editor.refresh_parsed();
        let url = app.editor.parsed.image_blocks[0].url.clone();

        app.dispatch_visible_image_decodes(0, 20);
        assert!(
            app.editor.images.status(&url).is_none(),
            "an image 400 rows down must not be fetched from the top of the document",
        );

        let rows = app
            .editor
            .parsed
            .source_map
            .rendered_lines_for_block(app.editor.parsed.image_blocks[0].block_idx);
        app.dispatch_visible_image_decodes(rows.start.saturating_sub(5), 20);
        assert!(
            app.editor.images.status(&url).is_some(),
            "scrolling to it must request it",
        );
    }

    #[test]
    fn a_pending_prompt_is_not_stacked_twice_by_navigation() {
        // Navigating before answering the startup prompt must not queue a
        // second copy.
        let mut app = app_with_buffer("![a](img.png)\n", 0);
        app.on_document_contents_swapped();
        let (_f, path) = md_file("![b](other.png)\n");
        app.navigate_to_file(path);
        assert_eq!(
            app.modal_stack.count::<ImagesEnabledPromptModal>(),
            1,
            "one pending images prompt, not one per document"
        );
    }

    // ── Remembered cursor ─────────────────────────────────────────────────

    /// Build an app the way `main` does: a real file on disk, and the state `state.toml` holds.
    fn app_on_file(
        path: PathBuf,
        config: crate::config::Config,
        state: crate::config::State,
    ) -> App {
        use crate::config::{KeyBindingOverrides, Theme};
        use crate::terminal::{Capabilities, ColorDepth};

        let caps = Capabilities {
            color_depth: ColorDepth::TrueColor,
            ..Capabilities::default()
        };
        App::new(
            config,
            state,
            KeyBindingOverrides::default(),
            (&Theme::default()).into(),
            Some(path),
            caps,
            Vec::new(),
        )
        .expect("build app")
    }

    /// Blank-line-separated paragraphs: one rendered line each, so rendered row == paragraph index
    /// and the centering arithmetic in these tests needs no wrap model.
    fn paragraphs(count: usize) -> String {
        (0..count).map(|i| format!("para {i}\n\n")).collect()
    }

    #[test]
    fn a_remembered_cursor_lands_at_the_vertical_middle_on_the_first_frame() {
        let src = paragraphs(40);
        let (_f, path) = md_file(&src);
        let offset = src.find("para 20").expect("paragraph 20");
        let mut state = crate::config::State::default();
        state.remember_cursor(cursor_key(&path), offset);

        let mut app = app_on_file(path, crate::config::Config::default(), state);
        assert_eq!(
            app.pending_cursor_restore.map(|p| p.offset),
            Some(offset),
            "opening the file parks the position it was left at"
        );

        app.apply_pending_cursor_restore(H, W);

        assert_eq!(app.editor.cursor.offset, offset);
        assert_eq!(
            app.editor.cursor_screen_row(W),
            H / 2,
            "the remembered position is centered, not merely visible"
        );
        assert!(app.pending_cursor_restore.is_none(), "consumed once");

        // A later frame must leave it alone: the reader owns the scroll from here.
        let scroll = app.editor.scroll;
        app.apply_pending_cursor_restore(H, W);
        assert_eq!(app.editor.scroll, scroll);
    }

    #[test]
    fn a_remembered_cursor_near_the_top_clamps_to_the_top() {
        let src = paragraphs(40);
        let (_f, path) = md_file(&src);
        let offset = src.find("para 2").expect("paragraph 2");
        let mut state = crate::config::State::default();
        state.remember_cursor(cursor_key(&path), offset);

        let mut app = app_on_file(path, crate::config::Config::default(), state);
        app.apply_pending_cursor_restore(H, W);

        assert_eq!(
            app.editor.scroll, 0,
            "a document cannot scroll above its own top"
        );
        assert_eq!(app.editor.cursor.offset, offset);
    }

    #[test]
    fn the_restore_re_centres_while_a_decode_is_still_landing() {
        // An image block reserves `image_max_height` rows until its decode lands and only then
        // takes the image's real height, so a centre computed on the first frame is computed for a
        // row space the reader never ends up in.  Measured in the wild: a math-heavy document lost
        // 100 of its 178 rows over the first five frames, and the one-shot centre left the viewport
        // past the end of the settled document, painting an empty screen.
        let src = format!(
            "{}![a](a.png)\n\n{}",
            "para\n\n".repeat(20),
            "para\n\n".repeat(20)
        );
        let (_f, path) = md_file(&src);
        let offset = src.find("![a]").expect("image paragraph");
        let mut state = crate::config::State::default();
        state.remember_cursor(cursor_key(&path), offset);
        let mut app = app_on_file(path, crate::config::Config::default(), state);

        // No decode worker runs in a unit test, so ask the cache for the decode by hand — what the
        // settle loop keys off is `DecodeStatus::Pending`.
        let urls: Vec<String> = app
            .editor
            .parsed
            .image_blocks
            .iter()
            .map(|b| b.url.clone())
            .collect();
        assert_eq!(urls.len(), 1, "the image paragraph promoted to a block");
        for url in &urls {
            app.editor.images.request(url);
        }

        app.apply_pending_cursor_restore(H, W);
        let reserved = app.editor.total_visual_rows_for_mode(W);
        assert!(
            app.pending_cursor_restore.is_some(),
            "a decode in flight keeps the restore armed, so it can re-centre on the settled space"
        );

        // The decode lands — as a failure, which collapses the block to one row — and the document
        // gets much shorter under the reader.
        app.editor.images.set_failed(&urls[0], "test".to_owned());
        app.editor.refresh_parsed();
        app.apply_pending_cursor_restore(H, W);
        let settled = app.editor.total_visual_rows_for_mode(W);

        assert!(settled < reserved, "the collapse shortened the document");
        assert!(
            app.editor.scroll < settled,
            "the re-centred scroll stays inside the document ({settled} rows, was {reserved})"
        );
        assert!(
            app.pending_cursor_restore.is_none(),
            "nothing is pending, so the restore lets go"
        );
        assert_eq!(app.editor.cursor.offset, offset);
    }

    #[test]
    fn remember_cursor_off_neither_parks_nor_records() {
        let src = paragraphs(40);
        let (_f, path) = md_file(&src);
        let key = cursor_key(&path);
        let mut config = crate::config::Config::default();
        config.editor.remember_cursor = false;
        let mut state = crate::config::State::default();
        state.remember_cursor(key.clone(), 30);

        let mut app = app_on_file(path, config, state);
        assert_eq!(
            app.pending_cursor_restore.map(|p| p.offset),
            None,
            "nothing is restored"
        );

        // ...and the recording half writes nothing either: off is a pause, not a purge, so the
        // entry already on disk is left exactly as it was rather than following the cursor.
        app.editor.cursor.offset = 999;
        app.record_cursor_position();
        assert_eq!(app.state.cursor_for(&key), Some(30));
        assert_eq!(app.state.cursors.len(), 1);
    }

    #[test]
    fn leaving_a_file_records_its_cursor_once() {
        // The switch writes to `state.toml`; isolation keeps that off the real data dir.
        let _iso = crate::test_env::config_isolation();
        let src = paragraphs(40);
        let (_a, first) = md_file(&src);
        let (_b, second) = md_file(&src);
        let offset = src.find("para 30").expect("paragraph 30");

        let mut app = app_on_file(
            first.clone(),
            crate::config::Config::default(),
            crate::config::State::default(),
        );
        app.editor.cursor.offset = offset;
        app.load_file_into_editor(second).expect("load second file");

        assert_eq!(app.state.cursor_for(&cursor_key(&first)), Some(offset));
        assert_eq!(app.state.cursors.len(), 1, "one entry for the file left");

        // Leaving it again at the same place must not rewrite the machine file, which shows up as
        // nothing changing — a second file would have joined the list otherwise.
        app.record_cursor_position();
        assert_eq!(app.state.cursors.len(), 1);
    }

    #[test]
    fn opening_an_embedded_page_records_the_outgoing_file() {
        // Switching to a manual page clears `file_path`, so it is the last moment the file's
        // position is knowable — like a file switch, it must be recorded before the swap.
        let _iso = crate::test_env::config_isolation();
        let src = paragraphs(40);
        let (_f, path) = md_file(&src);
        let offset = src.find("para 30").expect("paragraph 30");

        let mut app = app_on_file(
            path.clone(),
            crate::config::Config::default(),
            crate::config::State::default(),
        );
        app.editor.cursor.offset = offset;
        app.load_doc_into_editor(crate::docs::DocId::Index);

        assert_eq!(app.state.cursor_for(&cursor_key(&path)), Some(offset));
    }

    #[test]
    fn an_untouched_or_pathless_buffer_records_nothing() {
        let src = paragraphs(40);
        let (_f, path) = md_file(&src);

        // Cursor at the top: the default the user already gets, so it earns no entry.
        let mut app = app_on_file(
            path,
            crate::config::Config::default(),
            crate::config::State::default(),
        );
        app.record_cursor_position();
        assert!(app.state.cursors.is_empty());

        // No file to reopen: a `--diff` review, or an embedded manual page.
        let mut pathless = app_with_buffer(&src, 0);
        pathless.editor.cursor.offset = 30;
        pathless.record_cursor_position();
        assert!(pathless.state.cursors.is_empty());
    }

    #[test]
    fn a_startup_anchor_outranks_a_remembered_cursor() {
        // A command-line `#section` is explicit intent and must win, on every settle frame — not
        // just frame 0.  The restore runs before the anchor each frame, so it drops itself when an
        // anchor is pending rather than re-centring it away once the anchor has consumed itself.
        let src = format!("{}## setup\n\n{}", "para\n\n".repeat(5), paragraphs(30));
        let (_f, path) = md_file(&src);
        let offset = src.rfind("para").expect("a paragraph near the end");
        let mut state = crate::config::State::default();
        state.remember_cursor(cursor_key(&path), offset);

        let mut app = app_on_file(path, crate::config::Config::default(), state);
        app.startup_anchor = Some("setup".to_owned());

        // The event-loop order: restore first, then anchor.
        app.apply_pending_cursor_restore(H, W);
        assert!(
            app.pending_cursor_restore.is_none(),
            "a pending anchor drops the restore outright"
        );
        assert_eq!(
            app.editor.scroll, 0,
            "the restore left the viewport for the anchor"
        );
        app.apply_startup_anchor(H, W);
        let setup = app
            .reveal_heading_for_fragment("setup")
            .expect("setup heading");
        assert_eq!(
            app.editor.scroll, setup,
            "the anchor lands on its section, unopposed on this and every later frame"
        );
    }

    #[test]
    fn an_offset_past_end_of_file_opens_at_the_top() {
        // The file was rewritten shorter since the cursor was left, so the offset can no longer
        // name a place: open at the top rather than clamping to a spot the reader never chose.
        let src = paragraphs(3);
        let (_f, path) = md_file(&src);
        let mut state = crate::config::State::default();
        state.remember_cursor(cursor_key(&path), 100_000);

        let mut app = app_on_file(path, crate::config::Config::default(), state);
        app.apply_pending_cursor_restore(H, W);

        assert_eq!(app.editor.scroll, 0, "opened at the top");
        assert_eq!(
            app.editor.cursor.offset, 0,
            "the stale offset was not applied"
        );
        assert!(
            app.pending_cursor_restore.is_none(),
            "and the restore let go"
        );
    }

    #[test]
    fn moving_to_the_top_updates_an_existing_entry_but_creates_none() {
        // `record_cursor_position` writes to `state.toml`; isolation keeps that off the data dir.
        let _iso = crate::test_env::config_isolation();
        let src = paragraphs(40);
        let (_f, path) = md_file(&src);
        let key = cursor_key(&path);

        // A file with an entry, left at the top, resumes at the top: offset 0 updates the entry.
        let mut state = crate::config::State::default();
        state.remember_cursor(key.clone(), 30);
        let mut app = app_on_file(path.clone(), crate::config::Config::default(), state);
        app.editor.cursor.offset = 0;
        app.record_cursor_position();
        assert_eq!(
            app.state.cursor_for(&key),
            Some(0),
            "the entry followed to the top"
        );

        // A file with no entry, left at the top, earns none: an offset-0 restore is the same as no
        // restore, so a fresh entry would only cost a cap slot.
        let mut fresh = app_on_file(
            path,
            crate::config::Config::default(),
            crate::config::State::default(),
        );
        fresh.record_cursor_position();
        assert!(fresh.state.cursors.is_empty());
    }
}
