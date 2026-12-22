# Editing

What edamame does with your Markdown, and the features built on top of it.

---

## Markdown support

edamame parses CommonMark plus [GitHub Flavored Markdown](https://github.github.com/gfm/) and a few other additions.

| Element | Markdown Source |
| --- | --- |
| Headings | `#` through `######`, and the underlined (setext) form |
| Emphasis | `**bold**` · `*italic*` · `` `code` `` · `~~strikethrough~~` |
| Highlight | `==highlighted==` |
| Lists | Bullet and ordered, nested, with loose or tight spacing |
| Task lists | `- [ ]` and `- [x]`, clickable |
| Tables | GitHub pipe tables, drawn as a real grid |
| Code | Fenced and indented, with the language token styled |
| Quotes | `>`, nesting other blocks inside |
| Links | `[text](url)`, `<url>`, `#heading` anchors, local files |
| Images | Local and remote |
| Footnotes | `[^1]` references and definitions, with jump-to navigation |
| Rules | `---`, drawn as a full-width line |
| Line breaks | Two trailing spaces, and soft wraps |
| Diagrams | ` ```mermaid ` fenced blocks |
| Math | `$$...$$` LaTeX math blocks |
| Frontmatter | `---` YAML and `+++` TOML metadata blocks |

### Things to know

**HTML comments are hidden.** `<!-- … -->` renders as nothing at all in Preview and Edit — useful for notes you don't want to see. They're visible and editable in Raw mode.

**Collapsible sections work.**

```markdown
<details>
<summary>Click to expand</summary>

Hidden content goes here, and it can use **Markdown**.

</details>
```

Demo:
<details>
<summary>Click to expand</summary>

Hidden content goes here, and it can use **Markdown**.

</details>

A section starts collapsed unless it has the `open` attribute. Click the summary or press `Ctrl-Space` when the cursor is inside to expand or collapse it. **Expand/collapse all sections** in the command palette does every section at once. Everything inside a section renders and edits as it does outside one: its headings appear in **Go to section** and the breadcrumb, and its images, diagrams and formulas render. Sections nest up to five deep and don't render in list items, quotes or footnotes.

The blank lines around the body (see above) are required, else the whole section will be treated as one block of HTML.

**Other HTML is shown, not rendered.** A `<sub>` or `<div>` tag appears as literal text in a muted code style. edamame does not parse HTML.

A comment inside a block of HTML, or on the line right after one with no blank line between, is part of that HTML, so it is shown with it, dimmed in your theme's code-comment color. Add a blank line before the comment to hide it. A comment directly under a `</details>` is hidden as usual.

**Smart punctuation is on**, and currently not configurable. Straight quotes render as curly ones, `--` becomes an en dash, `...` becomes an ellipsis. Your source file is untouched — this is display only.

**Paragraphs reflow to the width of your terminal.** If you hard-wrap prose in the source — a line break every 80 columns, say — those single line breaks are treated as spaces (except between two Chinese or Japanese characters). edamame joins them back into one paragraph and wraps it to fit the view, instead of showing a stack of ragged short lines. A deliberate line break — two trailing spaces or a backslash at the end of a line — is kept. Turn reflow off with **Reflow paragraphs** in the settings overlay, or `reflow = false` in `config.toml`.

Reflow applies to every paragraph, including the text of a list item, a blockquote or a footnote, which wraps under its bullet or bar. When the cursor enters a reflowed paragraph, it opens up to show your source lines exactly as written, `>` and `-` markers included, so you can edit them, and folds back up when you leave. With reflow off, every paragraph keeps your line breaks, one row per source line, including a break inside bold, italic or link text. 

**Frontmatter is shown as data, not prose.** A `---`-delimited YAML block (or a `+++`-delimited TOML one) at the top of a file renders verbatim — one row per source line, dimmed, with each key picked out from its value. It stays fully editable, and it is left out of an HTML export, since it describes the document rather than belonging to it.

**Only the very first line of the file can open frontmatter.** The delimiter has to be the first thing in the document — no blank line, no indentation, nothing above it — and it has to be closed by a matching delimiter. A `---` anywhere else is an ordinary horizontal rule, including one sitting directly above a heading, so section separators in an existing document keep working as they always did. A file that opens `+++` gets TOML frontmatter only, and vice versa. Note that a YAML block closed with `...` instead of `---` displays a `---` on that row — the source is unchanged, and moving the cursor into the block shows it as written.

**Fenced code blocks are syntax highlighted**, using the language you name on the opening fence — ```` ```rust ````, ```` ```python ````, ```` ```json ````. Over 200 languages are recognized, by name or by common alias (`rs`, `py`, `ts`, `sh`). Only the first word matters, so ```` ```rust,ignore ```` and ```` ```js {1,3-4} ```` still highlight while the fence label keeps showing what you wrote.

**The language is never guessed.** A fence with no language, or one naming a language edamame doesn't ship, renders as plain code.

Colors come from the active theme, so they follow whichever theme you're using and a custom theme can restyle them — see [themes.md](themes.md). Turn the whole thing off with **Syntax highlighting** in the settings overlay, or `syntax_highlighting = false` in `config.toml`. 

**Bare URLs are not auto-linked.** `https://example.com` on its own renders as plain text. Write `<https://example.com>` or `[text](https://example.com)`.

**Your file's line endings are preserved.** A file saved with Windows `CRLF` line endings is written back as `CRLF`, a Unix `LF` file as `LF` — including the lines you add while editing. A brand-new file uses your platform's default. This also means a `CRLF` file that changes underneath you no longer shows up as one big change in diff review just because of its line endings.

edamame includes a Markdown cheat sheet that provides a quick reference for what Markdown is supported and how to write it. You can access it from the command palette (**Show Markdown cheat sheet**).

---

## Formatting text

Select some text, then:

| Key (palette) | Action |
| --- | --- |
| `Ctrl-B` | Bold |
| `Ctrl-I` | Italic |
| *palette* | Inline code, strikethrough, highlight |

These toggle — run bold on already-bold text and the markers come off. They need a **non-empty selection on a single line**.

If `Ctrl-B` / `Ctrl-I` do nothing (or insert a tab), your terminal is the reason — see [terminal-compatibility.md](terminal-compatibility.md#keyboard).

**Insert Link** and **Insert Image** (palette) drop a `[link text](file path or URL)` snippet at the cursor, or wrap your selection as the visible text. The placeholder is left selected, so you can type straight over it.

---

## Lists

Press `Enter` at the end of a list item and edamame continues the list — copying the bullet, or incrementing the number. `Enter` on an empty item adds a blank line for loose spacing; another `Enter` ends the list.

**Ordered lists renumber themselves.** Insert an item in the middle and the numbers below follow. This runs after edits in Edit mode; it's deliberately switched off in Raw mode, where you own the text exactly as written. Undo and redo never trigger it, so they stay exact inverses.

 If a list's numbering has drifted — usually from pasted text — **Fix list numbering** in the palette re-sequences the list under the cursor in one undoable step.

### Task lists

`Ctrl-Space` toggles the checkbox on the current line. You can also **click the checkbox** directly; a click on the box toggles it without moving your cursor, while a click anywhere else on the line moves the cursor normally.

Completed items dim and get struck through. This is configurable in the theme.

---

## Tables

Tables render as a drawn grid, and edit a cell at a time. In Edit mode the cell you're in shows its raw text in place; everything else stays formatted.

### Creating one

`Ctrl-Shift-T`, or "Insert table" in the palette. You'll be asked for rows and columns. **The cursor has to be on a blank line or an empty list item** — otherwise you get an error flash instead of a table. Inside a list, the table goes where text you typed there would go:

### Moving around

| Key | Action |
| --- | --- |
| `Tab` / `Shift-Tab` | Next / previous cell |
| `Enter` | Next row |
| `Shift-Enter` | Insert a literal `<br>` |

Outside a table these keys function normally. `Tab` skips the empty cells of a row with fewer cells than the header, since there's no text there to land in; click one to type into it.

> `Shift-Enter` inserts `<br>`, which is how GitHub-flavored Markdown writes a multi-line cell. Be aware that edamame's own renderer currently shows it as literal `<br>` text rather than breaking the line, and HTML export strips it.

### Changing the shape

The arrow points the direction; `Shift` turns "move" into "insert".

| Key | Action |
| --- | --- |
| `Alt-↑` `Alt-↓` | Move row |
| `Alt-←` `Alt-→` | Move column |
| `Alt-Shift-↑` `Alt-Shift-↓` | Insert row above / below |
| `Alt-Shift-←` `Alt-Shift-→` | Insert column left / right |
| `Alt-Backspace` | Delete row |
| `Alt-Shift-Backspace` | Delete column |

All ten are in the palette as `Table: …` — worth knowing, because the `Alt-Shift` chords need a modern terminal.

### With a mouse

When your terminal supports a mouse, the table your cursor is in grows handles, wherever it sits (inside a list, quote, or footnote too):

- **`⠿`** at the left of a row, or on top of a column — drag to reorder
- **`⇔`** on the header row's dividers — drag to resize a column
- **`✕`** on the outer border — delete that row or column

![Editing a table in edamame](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/table_ops.gif)

While you drag the reorder handles, every place the row or column could land is outlined, with the one under your pointer highlighted.

The drag handles and delete buttons can be hidden with "Toggle table buttons" in the palette, or the settings overlay.

**Resizing a column writes a comment into your document** — `<!-- tui-columns: [80, _, 20] -->` on the line after the table — because that's the only place a width can persist. edamame asks before doing this the first time. The comment is invisible in Preview and Edit, and other Markdown tools ignore it. edamame uses a smart algorithm to calculate column widths by default, so this is usually not necessary.

### Repairing a table

Switch to Raw mode (``Ctrl-` ``). All the pipes and dashes become ordinary editable text and every guardrail is off.

---

## Footnotes

Write `[^1]` where you want a reference and `[^1]: the note` wherever the definition should live. References render as bracketed markers — `[^1]` becomes `[1]` — and references written back to back are joined into one marker, so `[^1][^2][^3]` renders as `[1,2,3]`.

`Ctrl-Enter` on a reference jumps to its definition; on a definition, it jumps back to the reference you came from. `Alt-←` also walks back.

Three palette commands help with upkeep:

- **Insert footnote** — adds an auto-numbered `[^N]` reference, picking the next free number
- **Delete footnote** — removes the footnote at the cursor: every reference *and* the definition, then renumbers
- **Renumber footnotes** — re-sequences numeric footnotes into the order they first appear. Named labels like `[^note]` are left alone.

---

## Links

`Ctrl-Enter` follows the link under the cursor. With a mouse: click in Preview, `Ctrl`-click in Edit or Raw.

What happens depends on the target:

| Target | Result |
| --- | --- |
| `http://…`, `https://…`, `mailto:…` | Opens in your default application |
| Any other scheme (`vscode://…`, `smb://…`, …), or a `mailto:` link that sets more than recipients, subject and body | Asks first, showing the full link, then opens in whichever application handles that scheme |
| Another `.md` file | Opens in edamame |
| Another `.md` file with `#heading` | Opens in edamame, scrolled to that heading |
| A local image (PNG, JPEG, GIF, WebP, BMP) | Opens in your default application |
| Any other local file | Asks first, showing the full path, then hands it to the OS |
| `#heading` | Jumps within the document |
| `[^note]` | Jumps to the footnote |

A file path is read the way GitHub and your browser read it: percent-escapes are decoded, so `[report](my%20report.pdf)` opens `my report.pdf`, and a `?query` is ignored. A file name containing a literal `%`, `#` or `?` must be written `%25`, `%23` or `%3F`. Images are read the same way. A link or image naming a file on another computer, such as `//server/share/notes.md`, is never opened ([why](security.md#files-on-other-computers-are-never-opened)).

A heading is named by its GitHub-style slug: lowercase, punctuation and symbols dropped, each space turned into a hyphen — `## When the file changes` is `#when-the-file-changes`. When two headings share a slug, the later ones get `-1`, `-2`, … appended, as on GitHub. A bare `#` goes to the top of the document. That is the same fragment GitHub and your browser resolve, so a link that works here works everywhere else too. If nothing in the target document matches, the file still opens and the hint line tells you the section wasn't found.

`Alt-←` / `Alt-→` move back and forward through everywhere you've been — across files and within a document. Leaving a modified file prompts first.

> Links that could run something ask first. See [security.md](security.md#links-that-could-run-something-ask-first).

---

## Search and replace

`Ctrl-F` opens a box with **Search** and **Replace** fields. What you get depends on whether you fill in Replace.

![Search matches highlighted in a document, with the focused match emphasized](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/search.jpg)

**Leave Replace empty** and you get highlighting you can navigate. Matches are marked, `Tab` and `Shift-Tab` walk them, `Esc` clears. You can keep editing normally throughout.

**Fill Replace in** and the flow takes over the keyboard until you're done:

| Key | Action |
| --- | --- |
| `Tab` / `Shift-Tab` | Next / previous match |
| `r` | Replace this one and move on |
| `a` | Replace all — a single undo step — and exit |
| `Esc` | Leave, staying where you are |

While replacing, editing keys are held back so a stray keystroke can't rewrite the document out from under the match list. Navigation, copying, scrolling and saving still work.

**Case sensitivity differs between the two, deliberately.** Navigating is *smartcase*: a lowercase search matches any case, but as soon as you type a capital it becomes exact. Replacing is always case-sensitive, so searching `color` never rewrites a `Color` you didn't mean to touch.

Searches are literal text, not regular expressions. (Vim mode's `:s` does take regexes; see [vim-mode.md](vim-mode.md).)

**A search can cross a line break**, written as `\n`:

| Type | Matches |
| --- | --- |
| `\n` | a line break |
| `\t` | a tab |
| `\r` | a carriage return |
| `\\` | a single backslash |

So `\n` finds every line ending in two spaces, and replacing it with a space joins those lines. The Replace field takes the same escapes, so you can also replace *with* a line break.

Because a backslash starts an escape, **a literal backslash must be typed `\\`** — and anything else after a backslash (`\d`, say) is reported as an error rather than searched for. Pasting handles this for you: paste text containing backslashes or line breaks and it arrives correctly escaped.

**Go to section** (`Ctrl-G`) is often what you actually want: a fuzzy search list of every heading, previewing as you arrow through it. `Esc` puts you back.

---

## When the file changes underneath you

If something else writes the file you have open — a `git checkout`, a formatter, an AI agent — edamame will not silently swap it out.

**With no unsaved changes**, it opens **diff review**: your version and the new one, stacked, hunk by hunk, with word-level highlighting inside changed lines. Tables are split per row, so you can take one row and leave another.

The parts of the document that *didn't* change still look like the document you were reading a moment ago — headings styled, tables as grids, images in place. Only the changed regions drop to raw source, so the `-`/`+` markers mark out exactly what is under review and everything else reads as context.

![Diff review showing added and removed hunks with word-level highlighting](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/diff_review.jpg)

| Key | Action |
| --- | --- |
| `Tab` / `Shift-Tab` | Move between hunks |
| `y` / `n` | Accept / reject this hunk |
| `Y` / `N` | Accept / reject everything (asks first) |
| `Backspace` | Undecide this hunk |
| `Esc` | Finish |

`Esc` only works once every hunk is decided, and then asks before writing. So nothing is applied until you've seen all of it and said yes. Editing and saving are unavailable while a diff is open; the merged result becomes a normal undoable edit afterwards.

**With unsaved changes**, you get a conflict prompt instead, with **Merge** to enter diff review when you're ready.

**If the file was deleted**, edamame tells you and offers to write your buffer back out — it's now the only copy.

If you prefer not to enter diff review when the file is overwritten, set `diff_on_change = false` and a clean buffer reloads silently. A modified buffer always asks so that your changes aren't lost.

### Using edamame as a git difftool

`edamame --diff <old> <new>` opens the same review over two files you name, **read-only**. Git can hand it a pair without disturbing the diff tool you already use for everything else.

**Nothing to configure** — `-x` runs a command with the two paths appended:

```
git difftool -y -x 'edamame --diff'
```

`-y` skips the per-file `Launch 'tool' [Y/n]?` prompt. Your `diff.tool` is neither read nor changed, and no pathspec is needed: edamame automatically skips non-Markdown files (those that don't have a .md or .markdown extension) and those that can't be read as UTF-8 text.

**If you reach for it often**, name the tool once and wrap it in an alias:

```
git config --global difftool.edamame.cmd 'edamame --diff "$LOCAL" "$REMOTE"'
git config --global alias.mdiff 'difftool -y -t edamame'
```

```
git mdiff
git mdiff main..HEAD
```

`-t` overrides `diff.tool` for that one command only, so whatever you use for everything else stays your default.

Either way, git walks the changed files one at a time.

| Key | Action |
| --- | --- |
| `Tab` / `Shift-Tab` | Move between hunks |
| `Esc` | Done with this file — go to the next |
| `Ctrl-Q` | Quit diff — end the whole walk |

**Quitting ends the walk, with no extra flags.** `Ctrl-Q` stops the review where you are and leaves the remaining files unopened; git exits quietly, the way it does for any interrupted command. (Under the hood it raises the same `SIGINT` a `Ctrl-C` at the terminal would. Your shell may report `git difftool` as interrupted; that is what happened.)

If you'd rather see the rest of a changeset in your usual tool in the same pass, that's the gitattributes route below.

Don't combine this with `--dir-diff` (`-d`): that hands the tool two *directories* to compare at once, and edamame only supports one pair of files at a time.

<details>
<summary>Advanced: set up a gitattributes diff driver</summary>

To have git choose edamame for Markdown on its own — no flags, and for plain `git diff` as well — use a gitattributes diff driver. It needs a small wrapper, because git calls a driver with seven arguments rather than two:

```sh
#!/bin/sh
# ~/bin/edamame-gitdiff
# git passes: path old-file old-hex old-mode new-file new-hex new-mode
exec edamame --diff "$2" "$5"
```

```
git config --global diff.edamame.command ~/bin/edamame-gitdiff
echo '*.md diff=edamame' >> .gitattributes
```

Both `git diff` and `git difftool` honor the attribute, and only for the paths it matches — a `git difftool` run will send your `.md` files to edamame and everything else to your usual tool. The catch is the pager: `git diff` pipes its output through one, which a full-screen program can't share, so use `git --no-pager diff` (or set `GIT_PAGER=cat`). `git difftool` uses no pager and needs nothing extra.

</details>

---

## Images

Local and remote images render inline, given a terminal that can do it.

edamame asks the first time a document with images comes up (`"ask"` is the default), and asks separately before fetching anything over the network. That includes a document you open from inside edamame by following a link — if the file you launched on had no images, the question comes when you reach one that does. Both answers can be "just this once" or "remember this"; either way you're only asked once per session.

Where images can't be shown you get an `[Image: alt text]` placeholder, so the document still reads.

Move the cursor into an image and it's replaced by its `![alt](url)` source line, the way any other block reveals — the rows the picture occupied close up and the document reflows around the single line you're editing. Move the cursor out and the image comes back.

![An inline image collapsing to its Markdown source as the cursor enters it, and back again](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/image.gif)

**Pasting images.** `Ctrl-V` pastes an image when the clipboard holds a screenshot (or other copied pixels) and no text. The image is stored as a PNG relative to your document and is referenced by that relative path.

- A prompt shows the path the image will be saved to, relative to the document's folder, e.g. `images/20260928-143012.png`. edamame infers the location from the other images in the document (default `images/`). The file is named with the current date and time.
- The path must be relative, end in `.png`, and contain no `:` or control characters. An existing file is never overwritten. Paths that traverse the parent directory (e.g. `../assets/`) are allowed, but require an extra confirmation when exporting (see [Security](security.md#exports-ask-before-embedding-files-from-outside-the-documents-folder)).
- An unsaved document has no folder yet, so you're asked to save it first.
- The image is inserted on its own line, separated from the text around it by blank lines, which is what makes it render as an image rather than a line of text. Inside a table, list, blockquote, or footnote it's inserted at the cursor instead, since blank lines there would end the element early. Alone on its line it then renders as a picture; inside a table, or next to text, edamame shows an image placeholder rather than the picture, but GitHub and HTML export display it.

An image can't be pasted into a heading, a code block, or other literal text. Text is preferred if both text and an image are on the clipboard. **Paste image from clipboard** in the command palette — bindable as `PasteImage` — always tries to paste an image, ignoring text. A picture *file* copied in a file manager isn't pixels, so it isn't pasted.

edamame reads the clipboard of the machine it runs on, so over SSH an image paste finds nothing. Some terminals also keep `Ctrl-V` for their own paste, which only ever carries text; use the palette command instead.

**Formats:** PNG, JPEG, GIF, BMP, WebP, and SVG. Anything else is reported as an unsupported image rather than rendered — the list is kept deliberately short because edamame decodes images from documents you may not trust. Animation is not supported for any format.

**Requirements:** an image protocol — Kitty, iTerm2, or Sixel — *and* 24-bit color. Below truecolor, edamame declines to render images at all, because the result would be badly quantized. Half-block rendering is available as a low-fidelity fallback and is used when images are clipped off screen and when scrolling, as an optimization. See [terminal-compatibility.md](terminal-compatibility.md#images-and-diagrams) for which terminals qualify.

Size ceilings are `max_width` / `max_height` in [configuration](configuration.md#images); images scale to fit and keep their aspect ratio.

## Diagrams

Fenced ` ```mermaid ` blocks are rendered to images:

````markdown
```mermaid
graph TD
    A[Start] --> B{Works?}
    B -->|yes| C[Ship it]
    B -->|no| D[Fix it]
    D --> B
```
````

Same terminal requirements as images, and its own consent prompt — you can enable diagrams without enabling images or vice versa.

Move the cursor into a diagram and the image is replaced by its full mermaid source, exactly as a fenced code block reveals — however tall or short the rendered image was, every source line is shown and the rest of the document reflows around it. Move the cursor out and the image comes back.

![A rendered Mermaid diagram opening to its source as the cursor enters it](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/diagram_reveal.gif)

Rendering happens in the background and results are cached by content, so editing one diagram doesn't re-render the others. Mermaid is the only diagram language supported. A diagram that fails to render reports it on the hint line and leaves the code block visible.

## Math

A paragraph containing only a `$$...$$` block renders a LaTeX formula as a display-math image:

```markdown
$$
\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}
$$
```

Rendering is pure Rust — no LaTeX or other program needs to be installed. Math uses the **same terminal requirements and the same consent prompt** (the *Figures* setting) as diagrams.

Move the cursor into a formula and its `$$...$$` source opens just below the rendered image to edit — the image stays put and the document reflows beneath it, with the formula re-rendered live as you type. Move the cursor out and the source collapses away, leaving the rendered formula. To hide the preview and edit the source alone (like a diagram), turn off **Math edit preview** in the settings overlay, or set `math_preview = false` under `[figures]`.

![LaTeX math formula rendered in edamame](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/math.png)

Only whole-paragraph `$$...$$` math is rendered as an image. Inline `$...$` and math mixed with other text in a paragraph stay as their literal source. An HTML export renders display-math paragraphs as images too — the same *Inline figures* toggle that controls diagrams (see [Exporting](#exporting)).

When *Figures* is off, a `$$...$$` paragraph isn't rendered to an image — it shows as a `math` code block instead (a `math` header over the formula source), exactly the way a ` ```mermaid ` fence stays a code block. Move the cursor onto the opening or closing `$$` line to edit the delimiters.

---

## Exporting

"Export…" in the palette opens the export modal. There are these options:

- **Title** — the document title
- **Inline images** — embed local images in the file as Base64 (self-contained but larger) or leave them as links
- **Inline figures** — render mermaid diagrams and `$$...$$` display math into the file as images, or leave them as source
- **Stylesheet** — the bundled one, or your own
- **Format** — the output format, HTML by default

For your own stylesheet, drop a `.css` file into the `export/` folder in your config directory and it appears in the picker. A `default.css.example` is written there to start from.

The output lands beside your document — `notes/guide.md` exports `notes/guide.html`.

Headings get the same anchors as on GitHub, so a link to a section of the document works in the exported file.

Fenced code blocks are syntax highlighted in the export, for the same languages the editor recognizes. The bundled stylesheet picks colors that suit a light page, a dark page, and print, rather than your edamame theme. In your own stylesheet, color the `hl-keyword`, `hl-string`, `hl-comment`, `hl-number`, `hl-type`, `hl-function`, and `hl-attribute` classes. A stylesheet that doesn't mention them shows code plain. edamame never overwrites the `default.css.example` in your config directory, so one written by an older version lacks these rules: delete it and the next launch writes a current copy.

Raw HTML in the document is kept, so `<details>`, `<kbd>`, `<sub>`, `<sup>`, `<br>`, `<img width="…">` and `<p align="center">` work as they do on GitHub. Anything that could run in a browser is removed on the way out for security: scripts, event handlers such as `onclick`, `<style>` blocks and inline styles, and links using `javascript:`, `vbscript:` or `data:` (the link text stays). Links to other apps, such as `obsidian://`, `vscode://` or `file://`, are kept. With **Inline images** on, an image from outside the document's folder — reached through `../`, an absolute path, or a symlink — is never embedded silently: edamame lists those files by their full path and asks first. **Embed** includes them; **Don't embed** leaves them as links. The reasoning is in [security.md](security.md).

### Other formats

HTML is the only format edamame writes itself, but it will hand that HTML to a converter you nominate, which is how you get PDF, DOCX, EPUB or anything else your tools can produce. See [configuration.md](configuration.md#exportcustom) for how to add your own custom export formats.

For these formats **Inline images** is always on, and **Don't embed** leaves an outside image out of the file rather than as a link. [Security](security.md#exports-ask-before-embedding-files-from-outside-the-documents-folder) explains why. If any image had to be left out (not approved, a remote image you haven't allowed, or a file edamame couldn't read), the export's confirmation says how many.

---

## Editing elsewhere

**Open in external editor** (palette) saves your buffer, hands the file to `$VISUAL` or `$EDITOR`, and reloads when you come back. Useful for a big mechanical change you'd rather do in your usual editor, such as a complex substitution that edamame's Vim mode doesn't support.

---

## Other things worth knowing

**Undo** groups sensibly — a typed word is one step, not one per character. `Ctrl-Z` / `Ctrl-Shift-Z` (or `Ctrl-R`).

**Autosave** is off by default. Turned on, it writes after you stop typing for a few seconds. Files with no name are never autosaved, since there's nowhere to put them.

**Saving is crash-safe.** Before overwriting a file, edamame copies it to a backup in the same folder (following symlinks). The backup is removed following a successful save, so you normally never see it. If a crash or power loss happens during a save, the backup stays behind for manual recovery. The file itself is rewritten in place, so links, permissions and ownership are kept.

**Selection with a mouse**: drag to select, double-click for a word, triple-click for a line. `Shift`+click (or `Alt`+click) extends the selection to where you click, which is the quick way to select a long stretch: click at one end, scroll, then `Shift`+click at the other. Inside a table, dragging stays within the cell, but a `Shift`+click outside the table extends past it. Scrolling never moves the cursor.

**Line numbers**, a **width cap** for wide terminals, and **big block-letter H1s** are all available and all off by default — see [configuration.md](configuration.md). Line numbers count *source* lines in every mode, so a given line carries the same number in Raw as in Rendered, and the same one your other editor shows.

What changes between modes is which numbers are *shown*, never which number a line gets. A rendered view has rows that belong to no source line, and source lines that occupy no row:

- Rows that exist only because of how a block is drawn — a table's borders, the rows an image or a diagram reserves, the continuation rows of a wrapped line — are left blank.
- A line with no row of its own is simply not numbered anywhere in Preview or Rendered. That covers a hidden block-level HTML comment and a blank line that the renderer swallows inside a list item. Switch to Raw to see them.

So the numbers down the gutter may skip, but they never disagree: the number beside a line of text is always that line's number in the file.
