# Terminal compatibility

edamame runs in any terminal, but a handful of features are dependent on certain features not all terminals have. When one is missing, edamame adapts — it swaps in a theme built for 256 colors, keeps `[Image: …]` placeholders in place of pictures, and tells you which key chords won't work. The command palette (`Ctrl-P`) reaches every command regardless of mouse and key chord support.

This page covers what depends on the terminal, how to find out what yours supports, and what to do about each gap.

---

## What depends on the terminal

| Feature | Needs | Without it |
|---|---|---|
| Images and diagrams | 24-bit color **and** an image protocol | `[Image: alt text]` placeholders; the document still reads |
| Most themes | 24-bit color | A 256-color theme is substituted for the session |
| `appearance = "auto"` | A terminal that reports its color scheme or background color | The dark theme is used |
| Mouse selection, table handles | Mouse reporting | Keyboard equivalents for everything; table handles are hidden |
| A handful of chords | The kitty keyboard protocol | Those chords never arrive; use the palette or rebind |
| Box-drawing and marker glyphs | A UTF-8 locale | Garbled table borders and list markers |

## Checking your terminal

Three ways, all showing the same five capabilities:

- **The welcome notice.** When you first open edamame, a terminal capabilities summary is displayed in the welcome screen, which shows what your terminal supports. `Ctrl-P` → "Open welcome / terminal setup" reopens the setup screen, which carries the same summary and lets you change the settings that depend on it.
- **The capabilities notice.** The first time you launch edamame in a terminal it hasn't seen before, it reports what that terminal supports. This appears **once per terminal**, not every launch.
- **`edamame --doctor`.** This command prints the same summary plus the reported color scheme and system facts, formatted for pasting into a bug report. See [getting-started.md](getting-started.md#command-line-flags).

![The terminal capabilities notice, listing color, image, mouse and keyboard support](https://raw.githubusercontent.com/mijowi/mijowi.com/refs/heads/main/edamame/media/terminal_capabilities.jpg)

---

## Color

edamame detects three tiers: **truecolor** (24-bit), **256 colors**, and **no color**.

Most of the 28 built-in themes pick 24-bit colors, which a 256-color terminal quantizes — routinely landing a foreground and its background on the same entry, which is unreadable rather than merely approximate. So below truecolor edamame switches to whichever of `256 Dark` / `256 Light` matches your current theme's appearance, and tells you why.

**That switch lasts for the session only.** Your `config.toml` keeps the theme you chose, so one config shared between a capable machine and a limited one is never clobbered. `256 Dark`, `256 Light` and `Monochrome Dark` are the three themes designed for weaker terminals; they're exempt from the substitution.

Most terminals advertise truecolor by setting `COLORTERM=truecolor` (or `24bit`). A few that don't are recognized by their own markers instead — kitty, WezTerm, iTerm2, Ghostty, and Windows Terminal. If yours supports it but edamame reports 256 colors, `COLORTERM` is usually what's missing — check whether it survives your shell startup, and see [tmux and multiplexers](#tmux-and-multiplexers) if you run one.

See [themes.md](themes.md) for the theme list and how to write your own.

### Light and dark

With [`appearance = "auto"`](themes.md#following-your-terminals-light-and-dark-mode), edamame asks the terminal whether it is light or dark (`CSI ? 996 n`) and picks your theme to match. These terminals answer:

- Contour
- foot
- Ghostty 1.0 or later
- kitty 0.38.1 or later
- Terminals built on VTE 0.82 or later, such as GNOME Terminal
- tmux 3.6 or later, which guesses from the background color if the terminal it runs in doesn't report a scheme
- Zellij 0.44.2 or later, when the terminal it runs in reports it

iTerm2 has support too, but some versions ignore the question.

A terminal that doesn't answer is asked for its background color instead (`OSC 11`), and edamame treats a background lighter than mid-gray as light. Most terminals answer this, including Alacritty, Konsole, and WezTerm, as do multiplexers that don't pass the first question through. It follows your terminal's colors rather than its light or dark setting, so a theme with an unusual background can be classified wrongly. If a terminal answers neither question, or Auto picks the wrong side, set `appearance` to `"light"` or `"dark"` instead.

On native Windows edamame can't ask either question, so Auto always uses your dark theme there, even in Windows Terminal; set `appearance` instead. Under WSL it asks as it does on Linux.

kitty and foot report the colors they are using, not your desktop's setting. For Auto to follow your desktop, the terminal has to switch its own colors first. kitty does this if you set up its automatic light and dark themes (`light-theme.auto.conf` and `dark-theme.auto.conf`); foot switches only by key binding or signal.

Ghostty follows your desktop only when its own `theme` names a light and a dark theme (`theme = "light:…,dark:…"`). With a single theme it always reports light, even when that theme is dark.

## Images and diagrams

Inline images and Mermaid diagrams need **an image protocol** — Kitty graphics, iTerm2 inline images, or Sixel — **and** 24-bit color. Below truecolor edamame declines to render them at all, because the result would be badly quantized; that refusal is session-only too, so a config shared with a capable terminal keeps working.

Where an image can't be shown you get an `[Image: alt text]` placeholder, so the document still reads. Diagrams and images are separate settings — you can enable one without the other. Details in [editing.md](editing.md#images).

## Mouse

With mouse reporting, you get click-to-place-cursor, drag selection, double- and triple-click, wheel scrolling, clickable links and checkboxes, and the drag handles on tables (`⠿` to reorder, `⇔` to resize, `✕` to delete).

**`Shift`+click** extends the selection, but many terminals keep `Shift`+click for their own text selection. edamame asks the terminal to pass it through, but not all do, such as foot. If `Shift`+click doesn't work, try **`Alt`+click**, which does the same thing, or change the terminal's setting (`selection-override-modifiers` in foot, `mouse-shift-capture` in Ghostty). Some Linux window managers use `Alt`+click to move windows, so it never reaches the terminal. In that case, change the terminal or window manager settings.

Without mouse reporting, every one of those has a keyboard equivalent, and edamame forces `table.show_buttons` off so it isn't drawing handles nothing can grab.

## Keyboard

Some chords can only be delivered by terminals that support the **kitty keyboard protocol**. The legacy encoding every terminal falls back to has no way to represent `Ctrl` combined with a non-alphabetic key, so those chords never arrive — the terminal usually just beeps.

Affected defaults:

- ``Ctrl-` `` (toggle raw mode)
- `Ctrl-Shift-T` (insert table)
- `Ctrl-B` / `Ctrl-I` (bold / italic — these collide with `Tab` and a control byte rather than vanishing)
- The `Alt-Shift-*` table chords

Terminals with support include kitty, Ghostty, WezTerm, foot, and recent Alacritty. Apple Terminal does not have it. On native Windows, Windows Terminal doesn't need it: it sends key input with its modifiers intact, so every chord reaches edamame. Other Windows terminals, such as VS Code's, may not, and are reported as legacy encoding.

**Workarounds, in order of least effort:** run the command from the palette (`Ctrl-P`); or rebind to a plain `Ctrl`+letter, which works everywhere — `ToggleRawMode = "ctrl+y"` is a good substitute. See [keybindings.md](keybindings.md#changing-a-keybinding).

### Option and the Alt chords on macOS

The `Option` key is not delivered as `Alt` uniformly, and the arrow chords are where it shows.

<details>
<summary>On a Mac? What each terminal sends, and how to fix it</summary>

| Terminal | `Option-←` / `Option-→` | Works out of the box? |
|---|---|---|
| Ghostty | Sent as the escapes `Alt-B` / `Alt-F` | Yes |
| iTerm2 | Sent as `Alt-B` / `Alt-F` | Yes |
| Apple Terminal | `Option` is dropped — arrives as a plain `←` / `→` | No |

edamame accepts `Alt-B` / `Alt-F` as aliases for `Alt-←` / `Alt-→`, which is what makes the first two rows work: those escapes are the readline word-motion sequences, and both terminals map the chord to them by default rather than sending a modified arrow. The alias is a fallback, so binding `alt+b` or `alt+f` to something of your own takes precedence over it.

Apple Terminal sends nothing that distinguishes `Option-←` from `←`, so no application can tell them apart. To fix it, add the mappings yourself in **Settings → Profiles → Keyboard**: `⌥←` → `\033b` and `⌥→` → `\033f` (using "Send Text"), which lands you on the same escapes the other terminals use. Or you can simply use the command palette for any affected actions.

`Option-↑` / `Option-↓` and the `Option-Shift-*` table chords are a separate matter: no terminal rewrites those, so they arrive as genuine modified arrows wherever `Option` is delivered as `Alt` at all (Ghostty does this by default on U.S. keyboard layouts; elsewhere set `macos-option-as-alt = true`).

</details>

## Unicode

Table borders, list markers and the cursor block are drawn with box-drawing and geometric characters. edamame reads your locale (`LANG` / `LC_ALL` / `LC_CTYPE`) to decide whether they're safe; a locale that doesn't name UTF-8 is reported as a ✗ on the capabilities notice. If borders come out as garbage, setting `LANG=en_US.UTF-8` (or your own language's UTF-8 locale) is the fix. Native Windows has no locale variables and needs none — edamame writes to the console in UTF-16 — so missing glyphs there come from the font.

## tmux and multiplexers

edamame works under tmux, with two caveats worth knowing:

- **Capabilities are the multiplexer's, not the outer terminal's.** tmux sits between edamame and your terminal and passes through only what it chooses to. Truecolor generally needs `set -g default-terminal "tmux-256color"` plus an `RGB` or `Tc` terminal-overrides entry; image protocols are passed through only in recent tmux versions, and inconsistently.
- **A reattached session carries stale environment.** `TERM_PROGRAM` and `LC_TERMINAL` aren't in tmux's default `update-environment`, so a session started under one terminal and reattached from another still advertises the first. edamame distrusts those hints inside tmux for exactly that reason, which costs a little image-protocol accuracy in return for not guessing wrong.

`edamame --doctor` reports whether it's running under tmux.

## Windows and WSL

**Windows is a best-effort platform.** edamame passes its test suite on Windows in CI, and each release has a prebuilt Windows binary, but nobody smoke-tests the running program, so everything on this page that depends on the terminal — images, mouse, the keyboard protocol, the clipboard, opening links, the external editor — is unverified there. If you run it, an [issue](https://github.com/mijowi/edamame/issues) with `edamame --doctor` output is the most useful thing you can send, whether or not something is wrong.

<details>
<summary>Native Windows: terminal, SmartScreen and file locations</summary>

- **Use [Windows Terminal](https://github.com/microsoft/terminal).** The legacy console (`conhost.exe`) has no alternate screen and no mouse reporting worth relying on; the TUI depends on both. Windows Terminal 1.22 and later can display Sixel images; it does not speak the Kitty graphics protocol.
- **The binary is unsigned.** The first time you run `edamame.exe` from the release `.zip`, Windows SmartScreen may warn that it is from an unknown publisher; choose "More info" → "Run anyway". The `.sha256` file next to each release archive lets you confirm the download first (`Get-FileHash edamame-x86_64-pc-windows-msvc.zip`).
- **Config lives in `C:\Users\<you>\.config\edamame`** and application state in `%APPDATA%` — see [configuration.md](configuration.md#where-config-lives).
- **`CRLF` files are preserved as `CRLF`**, and a new file gets `CRLF` on Windows — see [editing.md](editing.md).

</details>

<details>
<summary>WSL: file changes, links and the clipboard</summary>

**WSL runs the Linux build**, so it's supported the way Linux is, with three limitations that come from WSL itself rather than from edamame:

- **Documents under `/mnt/c` (or any other Windows drive) don't report changes.** The Windows-drive mount delivers no inotify events, so edamame never notices when another program edits a file there — the diff review that normally opens on an external change stays silent, and you'll see the new contents only on reopening. Files under the Linux filesystem (your WSL home, for instance) work normally.
- **Opening links needs an opener.** edamame hands URLs and non-Markdown files to `xdg-open`, which a bare WSL distribution may not have. Installing `wslu` provides `wslview`, which opens them on the Windows side; symlink or alias it as `xdg-open`.
- **The clipboard needs WSLg.** With WSLg (Windows 11, or Windows 10 with the Store version of WSL) the OS clipboard works through Wayland. Without it, copy and paste stay inside edamame's own kill-ring — everything works, but nothing crosses to other programs.

Windows Terminal is the usual host for WSL, so the native Windows notes on it apply to the terminal side.

</details>

---

## Tested terminals

> **In progress.** This table is being filled in as terminals are tested. A `?` means not yet verified, not "doesn't work" — if you run one of those, or another terminal not listed, `edamame --doctor` and a verification of the output on an [issue](https://github.com/mijowi/edamame/issues) is welcome.

✓ works · ✗ degraded or not supported · ? not yet tested

| Terminal | Color | Images | Mouse | Keyboard | Notes |
|---|---|---|---|---|---|
| Alacritty | ✓  | ✗| ✓ | ✓ recent | No image protocol |
| Apple Terminal | ✗ 256 | ✗ | ✓ | ✗ | Themes fall back to `256 Dark` / `256 Light`; see the `Option` notes above |
| foot | ✓ | ✓ Sixel | ✓ | ✓ | Wayland; clipboard needs `wayland-data-control`. A partly visible image uses the sixel band path |
| Ghostty | ✓ truecolor | ✓ Kitty direct | ✓ | ✓ |  On macOS, `macos-option-as-alt` for the `Alt` chords outside U.S. layouts |
| iTerm2 | ✓ truecolor | ✓ iTerm2 inline | ✓ | ✓ | Answers the Kitty graphics query without supporting placements; edamame corrects for this |
| kitty | ✓ | ✓ Kitty direct | ✓ | ✓ |  |
| WezTerm | ✓ truecolor | ✓ Kitty direct | ✓ | ✓ |  |
| VS Code terminal | ✓| ✗ | ✓ | ✗ | No image protocol; several key chords conflict with VS Code bindings.|
| Windows Terminal | ? | ? Sixel (1.22+) | ? | ? | Best-effort platform, not yet tested — see [Windows and WSL](#windows-and-wsl). |
| tmux (any host) | ✓ | ✓ | ✓ | ✗ | Depends on configuration — see [above](#tmux-and-multiplexers). Some `Ctrl` chords don't work. |

---

## Troubleshooting

**Colors look wrong or washed out.** Your terminal probably lacks 24-bit color; see [Color](#color).

**Images show as `[Image: …]`.** Either no image protocol, or no truecolor (or you don't have them enabled) — the capabilities notice says which.

**`Ctrl-B` / `Ctrl-I` do nothing, or insert a tab.** The legacy key encoding; see [Keyboard](#keyboard).

**`--doctor` says Images, Keyboard, and Scheme are `unknown`.** Those three are detected by writing a question to the terminal and reading its reply, so both stdout and stdin must be attached to a real terminal. Redirecting either (`edamame --doctor > report.txt`) makes them unanswerable. Copy from the screen instead.

**Nothing about my terminal is right.** `edamame --doctor` on an [issue](https://github.com/mijowi/edamame/issues) is the fastest route — it reports what edamame detected and the environment it detected it from.
