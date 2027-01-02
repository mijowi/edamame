# Configuration

Every setting edamame reads, what it defaults to, and where to change it.

Most people never need this page — the settings overlay covers the common options. Reach it from the command palette: **`Ctrl-P` → "Open settings"**.

---

## Where config lives

edamame follows the XDG convention on **every** platform, macOS included:

```
$XDG_CONFIG_HOME/edamame/     # if XDG_CONFIG_HOME is set to an absolute path
~/.config/edamame/            # otherwise
```

On Windows that `~` is your profile folder, so the config is at `C:\Users\<you>\.config\edamame` rather than under `%APPDATA%`. Under WSL it's the Linux home directory, not the Windows one.

Inside it:

| File | Purpose |
|---|---|
| `config.toml` | Everything on this page |
| `keybindings.toml` | Key overrides — see [keybindings.md](keybindings.md) |
| `themes/` | Your custom themes — see [themes.md](themes.md) |
| `export/` | Custom stylesheets for HTML export |

All four are created on first run and **never overwritten afterwards**. The shipped `config.toml` carries a one-line comment beside every setting and its default; this page is the fuller reference when you want the *why* behind one.

To find the folder from inside edamame: `Ctrl-P` → "Open settings" → the first row is "Open config folder". The second, "Open config.toml", opens the file in `$VISUAL` / `$EDITOR`.

To remove both directories along with the binary, see the [uninstall script](https://github.com/mijowi/edamame#uninstalling).

### When something is wrong with your config

Nothing about config loading is fatal. A missing file means defaults. A file that doesn't parse means defaults plus a warning. An unrecognized key is kept in the file and reported. Warnings appear in a modal at startup, naming the file and the key — so a typo tells you rather than silently doing nothing.

Saving from inside edamame **preserves your comments, blank lines, and section order** — settings are written surgically, not round-tripped.

---

## Appearance

| Key | Type | Default | Where |
|---|---|---|---|
| `theme` | string: one theme, or a light and a dark one | `"Edamame"` | Theme picker |
| `appearance` | `"dark"` \| `"light"` \| `"auto"` | `"dark"` | Theme picker |

```toml
theme = "light:GitHub Light,dark:Nord"
appearance = "auto"
```

`theme` is a built-in name or the filename stem of a file in `themes/`. See [themes.md](themes.md) for the full list and how to write your own.

To use different themes for light and dark, name both, in either order: `theme = "light:<name>,dark:<name>"`. `appearance` then decides which one is used:

- `"dark"` or `"light"` always uses that one.
- `"auto"` follows your terminal's color scheme. It needs [a terminal that reports it](terminal-compatibility.md#light-and-dark); in any other, edamame uses the dark theme.

With a single theme name, that theme is used whatever `appearance` says.

Change both from the theme picker: `Ctrl-P` → "Switch theme". There is no default chord for it, and no Appearance row in the settings overlay.

> On a first run in a terminal without 24-bit color, edamame seeds `theme = "256 Dark"` instead, because most themes quantize badly. If you later launch an existing config in such a terminal it substitutes an indexed-color theme **for that session only** — your `config.toml` keeps the theme you chose, so a config shared with a capable machine is never clobbered.

---

## `[editor]`

### Layout and display

| Key | Type | Default | Where |
|---|---|---|---|
| `line_wrap` | bool | `true` | file only |
| `code_block_wrap` | bool | `false` | file only |
| `preserve_blank_lines` | bool | `true` | file only |
| `show_line_numbers` | bool | `false` | overlay, palette |
| `big_h1` | bool | `false` | overlay, palette |
| `syntax_highlighting` | bool | `true` | overlay |
| `typewriter_mode` | bool | `false` | overlay, palette |
| `max_width_enabled` | bool | `true` | overlay, palette |
| `max_width_cols` | integer | `100` | overlay |

`line_wrap` wraps long lines at the terminal width. `code_block_wrap` is separate because wrapped code is often harder to read than clipped code.

`preserve_blank_lines` renders runs of blank lines as written. Standard Markdown collapses them to one; this keeps your spacing.

`big_h1` renders H1 titles as four-row block characters. It falls back to normal rendering when the title is wider than the viewport or contains non-ASCII characters.

`syntax_highlighting` colors fenced code blocks. The language comes only from the opening fence — edamame never guesses — so a fence with no language, or one naming a language it doesn't ship, renders as plain code. Token colors are theme fields (`syntax_keyword`, `syntax_string`, and the rest), so a custom theme can restyle or flatten them; see [themes.md](themes.md).

`typewriter_mode` is experimental: while editing, the cursor stays at the vertical middle of the viewport, using blank viewport padding at the start of a document so the first line is centered too. It keeps working at the end of the document and on visually wrapped lines, including CJK paragraphs. When you select text or place the cursor with the mouse, the viewport stays in place. The next keyboard movement or edit resumes centering, as it does after free scrolling. Press End to bring the last row into view, including when blank padding takes up part of the viewport. The padding is display-only.

`max_width_cols` caps the content column and centers it, which helps on very wide terminals. Values below **20** are clamped up. The status and hint rows always span the full width. No effect when the terminal is already narrower than the cap.

### Cursor and movement

| Key | Type | Default | Where |
|---|---|---|---|
| `visual_line_nav` | bool | `true` | overlay, palette |
| `cursor_blink` | bool | `true` | overlay, palette |
| `cursor_blink_ms` | integer | `530` | file only |
| `remember_cursor` | bool | `true` | file only |
| `mouse_scroll_lines` | integer | `1` | overlay |

`visual_line_nav` makes `↑`/`↓` move by visual rows, so the cursor keeps its screen column across a wrapped line. Set `false` to move by logical lines.

`cursor_blink_ms` is the half-period — the cursor toggles every this many milliseconds.

`remember_cursor` reopens each file where its cursor was when you last quit, instead of at the top. Disabling this stops both the remembering and the restoring, but does not delete existing data. This setting can only be changed in `config.toml`.

`mouse_scroll_lines` is lines per wheel tick, and also governs trackpad scrolling (where `1` usually feels best). Keyboard scrolling always steps one line and ignores this.

### Saving

| Key | Type | Default | Where |
|---|---|---|---|
| `autosave_enabled` | bool | `false` | overlay, palette, welcome |
| `autosave_idle_ms` | integer | `5000` | file only |

Autosave is a debounce, not a timer: every keystroke resets the clock, so a burst of typing produces one save at the end. A successful save flashes "Autosaved". **Buffers with no filename never autosave** — there is nowhere to write. Autosave is also suspended during diff review.

`autosave_idle_ms` must be **strictly between 1000 and 600000** (10 minutes). Anything outside that range is rejected at load with a warning and the default is used — so `0` can't quietly turn autosave into save-on-every-keystroke.

### External changes

| Key | Type | Default | Where |
|---|---|---|---|
| `diff_on_change` | bool | `true` | overlay, palette |
| `show_diff_intro` | bool | `true` | file only |

`diff_on_change` decides what happens when something else writes the file you have open **and your buffer is clean**: `true` opens diff review so you see each change; `false` reloads silently.

A buffer with unsaved edits always prompts, regardless of this setting. edamame never silently discards your work. See [editing.md](editing.md#when-the-file-changes-underneath-you).

`show_diff_intro` shows the explainer when diff review opens. The modal's "Don't show this again" flips it off; set it back to `true` here to bring it back — it is not in the settings overlay.

### Startup prompts

| Key | Type | Default | Where |
|---|---|---|---|
| `show_welcome` | bool | `true` | welcome modal |
| `check_for_updates` | bool | `true` | settings overlay, welcome modal |
| `daily_tips` | bool | `true` | settings overlay, tip modal |

`check_for_updates` is used by edamame to govern the automatic release check. It runs at startup or once a day (UTC) — and not before the first-run welcome screen has been answered, so turning it off there stops the first check too. It is silent unless there is a new release. Turning it off disables the automatic check, and leaves you out of the [usage count](security.md#the-update-check-sends-nothing-about-you).

`daily_tips` shows an occasional startup tip pointing at a less-obvious feature. Each tip is shown once. Turn it off here, in the settings overlay, or with the tip's own "Don't show tips" button. To read them any time, `Ctrl-P` → "Browse tips".

### Machine state (`state.toml`)

edamame's bookkeeping, such as when it last checked for updates or where you left the cursor in each file, live in a separate `state.toml` in the platform data directory, keeping `config.toml` entirely hand-editable and safe to share across machines:

| Platform | Path |
|---|---|
| Linux | `$XDG_DATA_HOME/edamame/state.toml`, else `~/.local/share/edamame/state.toml` |
| macOS | `~/Library/Application Support/edamame/state.toml` |
| Windows | `%APPDATA%\edamame\state.toml` |

---

## `[modal]`

| Key | Type | Default | Where |
|---|---|---|---|
| `handler` | `"default"` \| `"vim"` | `"default"` | overlay, palette, welcome |

```toml
[modal]
handler = "vim"
```

`"vim"` turns on modal editing — see [vim-mode.md](vim-mode.md).

Note that an unrecognized value is accepted without complaint and behaves as `"default"`, so check your spelling if vim mode doesn't appear.

---

## `[table]`

| Key | Type | Default | Where |
|---|---|---|---|
| `show_buttons` | bool | `true` | overlay, palette |
| `row_striping` | bool | `true` | file only |
| `warn_on_width_injection` | bool | `true` | file only |

`show_buttons` draws the mouse handles on tables — `⠿` to drag rows and columns into a new order, `⇔` to resize a column, `✕` to delete a row or column. They're inert without mouse support, so edamame forces this off on a terminal that has none.

`warn_on_width_injection` controls the confirmation shown the first time a column resize would write a `<!-- tui-columns: [...] -->` comment into your Markdown. That comment is how column widths persist; the modal's "Continue and don't ask again" flips this off.

---

## `[images]`

| Key | Type | Default | Where |
|---|---|---|---|
| `enabled` | `"ask"` \| `"always"` \| `"never"` | `"ask"` | overlay |
| `remote_policy` | `"ask"` \| `"always"` \| `"never"` | `"ask"` | overlay |
| `max_width` | integer | `100` | file only |
| `max_height` | integer | `24` | file only |
| `sharp_scrolling` | bool | `true` | file only |

`enabled` is the master switch. `"ask"` prompts the first time you open a document containing images.

`remote_policy` separately governs `http(s)://` image URLs — the same idea as an email client's "load remote images", and for the same reason: it stops a document tracking you the moment you open it. It has no effect when `enabled` is `"never"`.

`max_width` / `max_height` are ceilings in terminal cells. Images scale to fit inside that box, keeping their aspect ratio.

`sharp_scrolling` keeps images at their true resolution during scroll, on the kitty-family terminals (kitty, Ghostty, WezTerm) rather than dropping to a coarse half-block rendering. It's on by default; turn it off if images tear, flicker, or cause lag. This has no effect under tmux, where the placeholder renderer is always used.

> **Images need 24-bit color** as well as a supporting terminal. Below that, edamame declines to render them regardless of these settings — for that session only, so a config shared with a capable terminal keeps working. See [editing.md](editing.md#images) and [terminal-compatibility.md](terminal-compatibility.md#images-and-diagrams).

---

## `[figures]`

| Key | Type | Default | Where |
|---|---|---|---|
| `enabled` | `"ask"` \| `"always"` \| `"never"` | `"ask"` | overlay |
| `math_preview` | bool | `true` | overlay |

Controls rendering of ` ```mermaid ` diagrams and `$$...$$` display math. Deliberately independent of `[images]` so you can opt into one without the other. Same 24-bit color requirement.

 This gates in-app rendering; the parallel `[export.html].figures` key below gates the *export* side of the same pipeline.

`math_preview` controls the in-place editing of a `$$...$$` block. When on (the default), moving the cursor into a formula opens its editable source just below it, and re-renders the preview on every keystroke. When off, the image is replaced with the source, like a mermaid diagram.

---

## `[export.html]`

| Key | Type | Default |
|---|---|---|
| `stylesheet` | string | `"builtin"` |
| `inline_images` | bool | `false` |
| `figures` | bool | `true` |

These are the values the export modal opens with — for a custom target as well as for HTML, since a custom export converts the HTML these settings describe. Whatever you pick in that modal is written back here.

`stylesheet` is either the literal `"builtin"` or a path to a `.css` file. Drop stylesheets into the `export/` folder beside `config.toml` and they appear in the modal's picker. A `default.css.example` is written there on first run to copy from.

`inline_images` base64-embeds local images into the HTML so the file is self-contained. Off by default, partly because it makes large files and partly because an embedded file leaves your machine when you share the export. Images from outside the document's folder are listed in the export modal and embedded only if you confirm. A custom export (below) always embeds, whatever this is set to.

`figures` renders mermaid diagrams and `$$...$$` math and embeds them in the export as SVG images, which stay sharp at any zoom and in print. If off, each is left as its source in a code block.

See [editing.md](editing.md#exporting).

---

## `[[export.custom]]`

| Key | Type | Default |
|---|---|---|
| `name` | string | — |
| `command` | array of strings | — |
| `extension` | string | — |

An array of tables: repeat the block once per converter. Each entry adds a format to the export modal's Format list (beside HTML); choosing it renders the document to HTML using `[export.html]` above and then runs `command` over the result.

`name` is what the format will be listed as in the export modal's Format list.

`command` is an argv list, not a command line — it is executed directly, never through a shell, so quoting, globbing and `$VAR` don't apply. Use `["sh", "-c", "…"]` if you want them. Two placeholders are substituted anywhere in the list: `{html}` is the rendered intermediate file (a temp file, removed afterwards) and `{out}` is the file to write. A converter that writes to standard output instead is also handled — omit `{out}` and edamame captures and writes the output. The command runs with the document's directory as its working directory, so relative links resolve as they do in the document.

`extension` sets the output extension. `notes/guide.md` with `extension = "pdf"` writes `notes/guide.pdf`.

All three fields are required in practice. An entry missing one is left out of the export modal's Format list, with a startup warning that names its position.

```toml
[[export.custom]]
name      = "PDF (weasyprint)"
command   = ["weasyprint", "{html}", "{out}"]
extension = "pdf"

[[export.custom]]
name      = "DOCX"
command   = ["pandoc", "{html}", "-o", "{out}"]
extension = "docx"
```

The first entry adds "PDF (weasyprint)" to the Format list in the export modal, beside "HTML". Pick it and the rest of the form is unchanged — because the HTML your converter reads is the HTML those options describe, the stylesheet in particular. The one exception is **Inline images**, which is always on for a custom format (see [security.md](security.md#exports-ask-before-embedding-files-from-outside-the-documents-folder) for why). Choose your stylesheet with the final format in mind: for print, a `@page` rule in a custom `.css` is usually what you want.

Everything else works as it does for HTML — the output lands beside your document under the extension you configured, you're asked before overwriting, and the converter runs in the background so edamame stays responsive. If it fails, the modal shows you the error.

You can configure as many as you like; each becomes another row in the Format list. An entry that couldn't work — no name, no command, no extension — is left out of that list with a warning naming it, rather than becoming a format that fails once you've filled in the form. Your `config.toml` is left untouched, so the block stays there for you to correct.

---

## `[dev]`

| Key | Type | Default |
|---|---|---|
| `logging` | bool | `false` |

Writes `tracing` logs to your XDG data directory (e.g. `~/.local/share/edamame/`). When off, the subscriber is never installed and logging calls cost nothing. Useful when reporting a bug.

---

## Full example

A complete `config.toml` with non-default choices throughout:

```toml
theme = "Tokyo Night"
appearance = "dark"

[editor]
show_line_numbers = true
max_width_enabled = true
max_width_cols = 90
autosave_enabled = true
autosave_idle_ms = 3000
big_h1 = true
syntax_highlighting = true
cursor_blink = false

[modal]
handler = "vim"

[table]
row_striping = false

[images]
enabled = "always"
remote_policy = "never"

[figures]
enabled = "always"

[export.html]
inline_images = true

[[export.custom]]
name      = "PDF (weasyprint)"
command   = ["weasyprint", "{html}", "{out}"]
extension = "pdf"
```
