# Security

edamame is built to open Markdown documents you didn't write — a README in a cloned repository, a download, a file produced by an AI agent — without letting that document do anything you didn't ask for. This page explains what you're protected from, the settings that matter, and the one thing to stay careful about.

## What edamame trusts

**The documents you open are treated as untrusted**, along with anything they reference: images, diagrams, links, and remote URLs.

**Your own setup is trusted**: your configuration files, custom export commands, `$EDITOR`, and your terminal emulator. Anyone who can change those already controls your account, so edamame doesn't try to defend against them.

## What protects you

### Nothing in a document runs as a program

Document content never reaches a shell or runs as code. Mermaid diagrams and math formulas are drawn by renderers built into edamame that cannot execute code, read your files, or access the network, and the same is true of syntax highlighting in code blocks. SVG images can't read local files or reach the network either.

### Oversized or malformed content is bounded

A document can be crafted to exhaust memory or tie up the CPU — a tiny image file that expands to gigabytes when decoded, for example, or a code block designed to make highlighting crawl. edamame puts limits on images, diagrams, formulas, code blocks, and how deeply quotes and lists nest, and anything over a limit is shown in a simpler form rather than processed in full: an image becomes an `[Image: alt text]` placeholder, a diagram or formula is shown as its source, a code block is shown without colors, and nesting past the limit stops indenting further. Your text is never hidden; you can always read and edit it.

### Remote images are fetched only with your permission

An image hosted on the web can be used to tell a document's author when and where you opened it, like a tracking pixel in an email. By default edamame asks before loading remote images from a document. You can change this with `remote_policy` in [configuration.md](configuration.md).

Even after you allow it, edamame refuses to fetch from your own machine or your local network (your router, other devices, cloud-provider metadata services), so a document can't use edamame to probe what's behind your firewall.

### Files on other computers are never opened

An image or link path that names another machine, such as `//server/share/x.png`, is never loaded or opened. On Windows, opening one would connect to that server and offer it your sign-in credentials.

### Exported HTML is safe to share and open

An exported HTML file is usually something you send to other people, so edamame removes anything in it that could run in a browser. Harmless raw HTML in the document is kept: formatting such as `<details>`, `<kbd>` and `<sub>` survives, while scripts, event handlers like `onclick`, and styles are removed. Links that would run code (`javascript:`, `vbscript:`, `data:`) lose their target but keep their text. Diagrams and formulas are embedded as images, which a browser never runs code from.

### Exports ask before embedding files from outside the document's folder

With **Inline images** turned on (it's off by default), the export embeds the document's images into the HTML file. A custom export format such as PDF always embeds them. A document could reference a private image elsewhere on your computer, such as `../../Pictures/passport.jpg`, hoping you'll send it back inside the export. So:

- Images in the document's own folder (or below it) are embedded normally.
- Images from anywhere else are listed by their full path, and edamame asks you first. **Embed** includes them; **Don't embed** leaves them as links in HTML, and leaves them out of other formats.
- Only image files are ever embedded, so a document can't use this to pull in something like an SSH key.

A custom format always embeds because its converter (weasyprint, pandoc, …) would otherwise follow every image reference on its own, embedding a file from anywhere on your computer without asking and downloading remote images you haven't allowed. edamame does the embedding instead. Remote images are included only if you've allowed them, and are downloaded with the same protections as on screen.

### The update check sends nothing about you

Once a day, edamame downloads the latest release's version number and its changelog entry from GitHub to see if a new version exists. The request includes no information besides edamame's version number and the URL is fixed. As with any web request, GitHub sees your IP address; the project sees only the total. Nothing is installed. GitHub counts these downloads and the project records the total daily to estimate how many people use edamame. You can turn this off on the welcome screen or in Settings.

### Links that could run something ask first

A link whose address starts with anything other than `http:`, `https:` or `mailto:` opens in whichever app has claimed that kind of link: `vscode://` in your editor, `smb://` in a file manager that connects to a network share, or an app that runs with whatever the link tells it. Link text can hide where a link really goes, so edamame shows you the full link, with the part that decides which app opens it highlighted, and opens it only if you choose **Open**. A `mailto:` link asks too when it sets anything beyond the recipients, subject and body, since some mail clients will attach a file from your computer that the link names.

A link to a file on your computer that isn't Markdown or an image asks too: depending on your system, opening a file may *run* it rather than display it, and a document that arrives bundled with other files could link to one of them. edamame shows the full path with the file name highlighted. A file counts as an image only when both its name and its contents say so, so a program renamed to `photo.png` still asks.

## Reporting a problem

Please report privately rather than opening a public issue: [**Report a vulnerability**](https://github.com/mijowi/edamame/security/advisories/new).

The reporting policy — what's in scope, what to include, expected response time — lives in [`SECURITY.md`](../SECURITY.md) at the repository root.

---

*Contributors: how each of these protections works, and the invariants a change must not regress, are in [`dev/security-invariants.md`](dev/security-invariants.md).*
