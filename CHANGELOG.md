# Changelog

All notable changes to edamame are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Contributors: see [docs/dev/releasing.md](docs/dev/releasing.md) for how these notes are shipped and shown in the app.

## [Unreleased]

### Added

- edamame can follow your terminal's light or dark mode. Set **Appearance** to **Auto** in the theme picker and choose a theme for each. It works in terminals that report their color scheme, such as Ghostty, kitty, and foot, and in most others by checking how light the background is. The color scheme is checked when edamame starts.
- You can choose separate light and dark themes in `config.toml` with `theme = "light:GitHub Light,dark:Nord"`.
- New theme: Edamame Light, the light version of the default theme.
- `Shift-PageUp` / `Shift-PageDown` extend the selection by a page.
- `Shift`+click extends the selection to where you click, and holding the button and dragging keeps extending it. `Alt`+click does the same, for terminals such as foot that keep `Shift` with the mouse for their own text selection.

### Changed

- In terminals that allow it, `Shift`+drag now selects text in edamame instead of using the terminal's own selection.
- The daily update check now downloads the latest release's version number and changelog entry from GitHub to see if a new version exists. We use this GitHub download count to roughly estimate how many people use edamame. No information is sent other than your edamame version number. Turning off **Check for updates** opts you out. The manual update check sends nothing and does not add to the usage count.

### Fixed

- With `appearance = "light"`, a missing or unreadable theme file now falls back to a light theme instead of a dark one.
- Naming a theme that isn't installed yet while editing the config from edamame no longer loses that name the next time a setting is saved, and the warning no longer says `config.toml` was updated when it wasn't.
- In terminals without 24-bit color, a theme file with an error is no longer also reported as a theme the terminal can't display.
- With line numbers on, text could wrap at the wrong place and clicks could land one character off in some documents.
- Undo and redo now clear the selection. Before, it stayed at its old position, which could be over different text.
- In Raw mode, clicking a line below an image now places the cursor on that line. Before, it could jump to the image's line.
- Dragging a selection onto an image now includes the image.
- In Preview, a selection stays on its text when a section above it expands or collapses, or an image above it loads.

### Security

- Updated HTML export's sanitizer to fix a flaw in how it handled links in crafted MathML, and to stop crafted tables in a document's raw HTML from making export very slow.+- Updated HTML export's sanitizer to fix a flaw in how it handled links in crafted MathML, and to stop crafted tables in a document's raw HTML from making export very slow.

## [0.1.9] - 2026-12-05

### Added

- Collapsible `<details>` sections. A section expands or collapses with a click on the summary or closing `▴`, or `Ctrl-Space` while inside. Sections start collapsed unless they have the `open` attribute. **Expand/collapse all sections** added to the command palette.
- Images, Mermaid diagrams and single `$$` formulas inside list items, quotes and footnotes render as pictures, as they do at the top level. Before, an image there showed as a placeholder and a diagram as its code.
- edamame now follows percent-encoded file paths for links and images, such as `[notes](my%20notes.md)` or `file:///home/u/my%20file.pdf`, as GitHub does. A literal `%` or `?` in a file name must now be written `%25` or `%3F`.

### Changed

- Diff review highlights a run of changed words as one block, instead of word by word with gaps at the spaces between them.
- Math: `\tag{...}` labels are now set as text, as in KaTeX, so `\tag{A}` is upright. Write math in a tag as `\tag{$x^2$}` rather than `\tag{x^2}`.

### Fixed

- A document nesting quotes or lists thousands of levels deep no longer crashes edamame. Nesting past 64 levels stops indenting further.
- Math: automatic equation numbers of two or more digits now show every digit, `(10)` instead of `(1)`.
- An external change to the open file is no longer missed when the operating system drops file-change events under heavy filesystem activity.
- A pasted image whose file name contains `&`, ends in a space, or has a `\` before punctuation is now linked to the right file.
- On Linux, links to files and the buttons that open the config folder or an export now work when the file or folder name contains bytes that aren't valid text (UTF-8).

### Security

- edamame no longer opens a link or loads an image naming a file on another computer, such as `//server/share/notes.md`. On Windows, doing so offered that server your sign-in credentials.
- Following a link that opens another app, such as `vscode://` or `smb://`, or a local file that isn't Markdown or an image, now asks first and shows the full link. Other web (`http:`, `https:`) and `mailto:` links open directly as before.

## [0.1.8] - 2026-11-19

### Added

- An **Autosave** toggle on the welcome screen.

### Changed

- Prompts that appear on their own, such as an update notice, a file-changed warning, or diff review opened by an outside change, now ignore keys for a moment so you don't answer them by accident while typing.
- Diff review opens faster on large files.

### Fixed

- Saving a file that mixes `CRLF` and `LF` line endings now asks which one to use instead of silently converting every line.
- Saving now backs up the file first, so a save that fails partway, such as on a full disk, no longer loses the file's contents.
- Inline code no longer draws in the same color as its background with `--no-config`, or with a custom theme that leaves out the `code` or `bg` color.
- `--no-config` now uses the Edamame theme on terminals with 24-bit color, and 256 Dark otherwise.
- Preview: **Go to section** (`Ctrl-G`) now starts at the section at the top of the screen rather than wherever the cursor was.
- Preview: `Ctrl-Shift-T` (Insert Table) no longer opens the table prompt, matching other editing shortcuts.
- Preview: with wrapped lines, the status-bar breadcrumb no longer shows a later heading than the one on screen.
- Preview: entering edit with the cursor scrolled out of view now places it at the top of the screen. Before, it could land lower down or off screen, and the first keypress made the view jump.
- Scrolling down with the keyboard inside a long list, quote, table, code block or paragraph no longer sends the cursor back to the start of that block, which made the next keypress jump the view back up.
- A heading containing a footnote reference now gets the same `#anchor` as on GitHub, in the app and in HTML export, so links to it keep working once published.
- An HTML comment inside a block of HTML, or on the line right after one (such as after `</details>`), is now dimmed like other comments.
- Following a link to a missing file now says "File not found", and suggests the `.md` file if the link left off the extension. Before, it showed an unclear error, or nothing at all for a Markdown link. A linked Markdown file that can't be read now says why.
- Text containing recently added characters (Unicode 18) now lines up correctly in tables and wrapped lines.
- Vim: case-insensitive `:s` patterns with a non-ASCII range (such as `[à-ÿ]`) no longer miss some matches.
- Vim: a few rare `:s` patterns that combine back-references or lookaround with repetition no longer match the wrong text or crash the editor.
- Windows: edamame no longer occasionally hangs when it stops watching a file for outside changes, such as when opening another file or quitting.

### Security

- HTML export's sanitizer no longer lets crafted SVG or MathML in a document's raw HTML through into the exported file, where it could run script when the file is opened in a browser (RUSTSEC-2026-0533).

## [0.1.7] - 2026-10-28

### Added

- Releases now include a prebuilt Windows binary (`x86_64`), as a `.zip` archive. Windows is still a best-effort platform.
- Windows Terminal is detected, giving it 24-bit color and mouse support on native Windows and under WSL, and Sixel images from Windows Terminal 1.22.

### Fixed

- On native Windows, the capabilities notice and `--doctor` no longer warn about Unicode, or the keyboard (in Windows Terminal).
- `--doctor` reports an absent `TERM` or `COLORTERM` as `unset` rather than `unknown`.
- Vim: each command is its own undo step, so `x` `x` no longer undoes as one.
- Vim: `O` on a list's first item opens a new item above it instead of a plain line.
- Vim: a counted paste too large to build (over 64 MiB) is refused instead of exhausting memory.
- Vim: a paste that spans lines renumbers the ordered list it lands in.
- One undo now reverts an edit together with the list renumbering it caused.
- Links open on more Linux desktops when `xdg-open` fails.

### Security

Updated dependencies to include these fixes:

- Fixed security flaws in the math renderer that a crafted formula in a document could trigger (RUSTSEC-2026-0381, RUSTSEC-2026-0382).
- Fixed a flaw in HTML export's sanitizer that could let crafted raw HTML in a document through into the exported file.
- Fixed a TLS flaw in the connection used for remote images and the update check.
- Fixed flaws in the Markdown parser that let a crafted document make parsing very slow, freezing the editor.

## [0.1.6] - 2026-10-14

### Changed

- Paragraphs inside list items, blockquotes and footnotes now reflow to the window width like top-level paragraphs. With reflow off, every paragraph keeps your line breaks.
- Tables, code blocks and other blocks inside a list item now line up under the item's text. Insert table on an empty item, or on the blank line below one, puts the table inside the item.
- Blank `>` lines in a blockquote now show as empty quoted rows, as many as you wrote.

### Fixed

- Heading links now use GitHub's anchors, so links to headings with non-Latin, accented or formatted text (`#日本語`, `#café`) work. A bare `#` link goes to the top of the document.
- Tables inside list items, blockquotes and footnotes, and tables without edge pipes or with short rows, now work like any other table: one-cell editing, Tab, row and column commands, and the mouse handles.
- A `$$` math block at the start of a list item, or in a file with Windows (CRLF) line endings, now renders as a formula instead of running its lines together as text.
- HTML comments inside a list item, blockquote or footnote are now hidden, as they already were elsewhere.
- Layout fixes, mostly in lists, blockquotes, footnotes, tables and wrapped text: clicks, cursor, highlights and line numbers landing in the wrong place; missing or extra blank rows; misaligned indentation.
- CJK text now wraps between characters, keeps punctuation such as `。` and `「` with its text, and no longer adds blank rows in code blocks. A reflowed paragraph no longer shows a space where a Chinese or Japanese line was wrapped in the source.
- Accented letters and Korean text stored in decomposed form, common in files from macOS, now display correctly.
- An emoji or accented letter is now treated as one character: cursor keys in text fields, and vim motions and edits, no longer stop inside or split one. In vim mode, a decomposed accent no longer ends a word for motions, `diw`, `*` or double-click, and `f`/`t` no longer match the plain letter under it.
- A `---` further down a file that starts with frontmatter is no longer mistaken for more frontmatter.
- Pasting an image on the blank line after an indented code block or HTML block now works.
- Dragging to select no longer switches lines between rendered and Markdown source mid-drag.
- `==highlighted==` text containing an apostrophe, quotation marks, a dash or `...` now shows as highlighted.

### Security

- HTML export's sanitizer no longer lets crafted SVG animation tags or CSS `url()` values in a document's raw HTML through into the exported file, where they could run script when the file is opened in a browser.
- Fixed a TLS flaw in the connection used for remote images and the update check.

## [0.1.5] - 2026-10-05

### Added

- An uninstall script that removes edamame's config and state files, and the binary (deferring to the package manager if applicable).
- edamame remembers where you left the cursor in files and reopens it there. Turn it off with the `remember_cursor` setting in `config.toml`.
- Daily tips: once a day at startup, edamame shows a short tip about a feature you might not know about. Turn it off with the tip's "Don't show tips" button or the "Daily tips" setting. See all tips with Ctrl-P → "Browse tips".
- Partly visible images now display in full resolution instead of dropping to coarse half-blocks in kitty, Ghostty, WezTerm, and Sixel terminals.
- Images now stay sharp *during* scroll in kitty, Ghostty, and WezTerm. Disable with the new `sharp_scrolling` setting under `[images]` in config.toml if images tear, flicker, or cause lag.
- Syntax highlighting added to HTML export. The bundled stylesheet colors them for light, dark, and print; a custom stylesheet can style the `hl-*` classes (see "Exporting" in `docs/editing.md`).
- `Ctrl-V` pastes a screenshot (or any image) from the clipboard, saved as a PNG with a relative reference inserted. Text is preferred if the clipboard contains both, but **Paste image from clipboard** in the palette always pastes the image.

### Changed

- Editing is faster, most of all in large documents with code blocks or tables: up to 4× faster on Linux and 1.8× on macOS.
- edamame's bookkeeping (e.g. update-check timestamps) moved from config.toml to state.toml in your data directory. edamame migrates these values on the next launch, leaving config.toml fully hand-editable and safe to share across machines. No action needed.
- `Ctrl-V` into a numbered list now renumbers the list, like a paste from the terminal (e.g. `Ctrl-Shift-V`) already did.
- A self-contained HTML export can now embed images from outside the document's folder, such as a shared `../assets/` folder. edamame lists them and asks first; before, they were silently left as links.
- HTML export keeps raw HTML such as `<details>`, `<kbd>`, `<sub>`/`<sup>` and `<img width>`, removing only what could run in a browser. Before, all raw HTML was dropped.
- HTML export keeps links to other apps (`obsidian://`, `vscode://`, `file://`, …); only `javascript:`, `vbscript:` and `data:` links are removed. Before, anything but `http`, `https`, `mailto` and `tel` was removed.
- Exported diagrams and formulas are now SVG instead of PNG, so they stay sharp when zoomed or printed.
- **Inline images** in HTML export now also embeds raw-HTML `<img>` tags and `file://` images. Embedded SVGs are cleaned of external references.

### Fixed

- A document with the same image twice in the source now displays it in both places, instead of only the second.
- Copying an empty line no longer empties the system clipboard, and no longer hints "Copied".
- CJK and other wide characters now cursor-place, render, and wrap correctly in table cells.
- A custom export format (PDF, DOCX, …) no longer lets its converter read images from outside the document's folder without asking, or download remote images you haven't allowed. edamame now embeds every image itself, asking first about out-of-folder ones.
- Links to a heading (`[x](#section)`) now work in HTML export. Exported headings had no anchors, so these links went nowhere.
- An image that arrives in the document *after* it was opened now raises the images question. Previously nothing was asked unless the document contained an image at load, so the image stayed as its source line and never rendered.
- With cursor blink turned off, a code block's syntax colors now appear on their own instead of waiting for the next keypress.

## [0.1.4] - 2026-09-11

### Added

- Manually-wrapped paragraphs now reflow to the editor width. A paragraph wrapped in the source is joined into a single line and wrapped to fit the editor, instead of showing one short row per source line. A hard break (two trailing spaces or a backslash) still splits. Can be turned off in settings (Reflow paragraphs).
- edamame now displays LaTeX math. A `$$...$$` block renders as a formula image using pure Rust — no additional install needed. HTML export renders math as embedded images.

### Changed

- The editor is now capped at 100 columns by default, for more comfortable reading on wide terminals. Turn it off with the "Limit editor width" toggle in settings (Ctrl-P → Open settings). You can also change the character limit there.
- Editing large documents does less work per keystroke: the render cache now uses a faster hash and no longer caches blocks that are cheap to redraw, which removes a slowdown on long list- and math-heavy files.
- Math and diagrams have been combined as **Figures** in the diagrams consent setting, HTML export options, and the `[diagrams]` config section (an existing `[diagrams]` is rewritten to `[figures]` automatically on the next launch).

### Fixed

- Clicks now map to the correct character in table cells with formatting.
- Mermaid diagrams no longer have missing text when rendered on some systems.

## [0.1.3] - 2026-09-02

### Fixed

- edamame now respects your documents' existing line endings, whether Windows CRLF or Mac/Linux LF. A file with CRLF line endings no longer shows up as one big change in diff review. New documents decide line ending based on your OS.
- Removed the 'Esc Preview' hint and 'Exit to Preview' palette entry when vim mode is enabled.

## [0.1.2] - 2026-08-24

### Added

- Export to PDF, DOCX or anything else a converter on your machine can produce. See Docs: Configuration for more info.
- A Terminal compatibility page in the manual: what each capability affects, the workarounds, and a table of which terminals support what. The terminal-capabilities notice links straight to it.
- The manual now ships with and opens in the app. Ctrl-P → Help: Documentation for the index, or jump straight to a page (Docs: Keybindings, Docs: Vim mode, …). Pages are read-only, searchable, and link to each other; `Alt+Left` returns to what you were writing.
- After an upgrade, edamame shows the new version's release notes once, read from the changelog built into it. The Release notes button on the About page shows them again at any time.
- Syntax highlighting for fenced code blocks, covering over 200 languages. A fence with no language renders as plain code. Colors come from the active theme. Highlighting can be turned off in settings.
- Links to a section of another document — `[text](other.md#a-heading)` — now open that file and land on the heading. Works from the command line, too.
- `edamame --diff <old> <new>` opens a read-only review of two files, for use as a `git difftool`. `Tab` moves between hunks, `Esc` goes on to the next file, and `Ctrl-Q` stops the walk. Nothing is written. A pair that isn't Markdown or isn't readable as text is reported and skipped.
- YAML (`---`) and TOML (`+++`) frontmatter is rendered as a metadata block.
- Three theme keys for it: `frontmatter_delimiter`, `frontmatter_key`, `frontmatter_value`.

### Changed

- Diff review now shows the unchanged parts of a document as rendered Markdown — headings styled, tables as grids, images in place — so only the regions actually under review drop to raw source.
- Block quotes are marked with a subtle background wash instead of italic text, so emphasis inside a quote is visible as emphasis.

### Fixed

- Bold, italic, inline code, highlights, strikethrough and links now keep their styling inside a block quote.
- Following a link to a section of another document no longer fails with an OS launcher error.
- In vim mode, the paste shortcut now fills an open `:` or `/` command line, matching a terminal-level paste (⌘V, right-click); before it did nothing at all.
- Improved line wrapping. Wraps no longer splits on contractions, decimals, times, file names, emojis, opening brackets or quotes, and a wrapped line no longer can start with a space.
- Editing `config.toml` from inside edamame now applies every changed setting straight away, not only the theme and keybindings.
- A recovered failure in the diagram renderer or an image worker no longer hands the terminal back to the shell while edamame is still running.
- An empty file now correctly displays the cursor.
- Improved modal wrapping; modals no longer break up in a small terminal.

## [0.1.1] - 2026-08-18

### Added

- Startup update check. edamame now checks GitHub for a newer release at most once a day and shows a one-time notice, with the release notes, when a new version first appears. The check can be turned off in settings.
- "Check for updates" in the command palette, and a matching button on the About page.

### Changed

- The About page no longer contacts GitHub when it opens, and no longer shows a "Current release" row.
- The Markdown cheat sheet explains line breaks more clearly.

### Fixed

- Wrapped lines in raw mode no longer get a hanging indent — raw mode shows the file as written.
- The cursor and mouse clicks now land on the right character inside code blocks.
- Images now appear in files opened from within edamame, such as by following a link.
- Alt-Left / Alt-Right now work correctly for e.g. file navigation on macOS and other systems.
- A failed image render no longer takes the editor down with it.
- Debug logging (--log) now records the full trace instead of only startup lines.

## [0.1.0] - 2026-08-17

First public release.

[Unreleased]: https://github.com/mijowi/edamame/compare/v0.1.9...HEAD
[0.1.9]: https://github.com/mijowi/edamame/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/mijowi/edamame/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/mijowi/edamame/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/mijowi/edamame/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/mijowi/edamame/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/mijowi/edamame/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/mijowi/edamame/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/mijowi/edamame/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/mijowi/edamame/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/mijowi/edamame/releases/tag/v0.1.0
