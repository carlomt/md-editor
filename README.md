# MD Editor

A small native Markdown editor for macOS, written in Rust. It looks and behaves
like TextEdit: one window per document, autosave, versions, tabs, and nothing
else on screen.

## Features

- **Formatted view.** Read and edit the document with its formatting applied.
  Markdown syntax is hidden, and appears only around the caret.
- **Source view** (⌘U). Shows the plain Markdown source in a monospaced font.
- **Export** to PDF (⌘E) and HTML (⇧⌘E). The HTML is a single file: local images
  are embedded in it.
- **Printing**, find and replace, spell checking, dark mode, adjustable text size.
- English and Italian interface.

The file on disk is never reformatted: the editor always works on the original
text and only changes how it is displayed.

| Shortcut | Action |
|----------|--------|
| ⌘U | Show or hide the source |
| ⌘B, ⌘I, ⌥⌘K | Bold, italic, code |
| ⌘K | Link |
| ⌥⌘1, ⌥⌘2, ⌥⌘3, ⌥⌘0 | Heading 1–3, body |
| ⌘+, ⌘-, ⌘0 | Text size |
| ⌘E, ⇧⌘E | Export as PDF, HTML |

## Build

Requires macOS 12 or later, [Rust](https://rustup.rs) 1.88 or later, and the
Xcode command line tools (`xcode-select --install`).

```sh
scripts/bundle.sh
open "target/MD Editor.app"
```

To install it, move `MD Editor.app` to the Applications folder. During
development, `cargo run -- file.md` also works.

The app is signed ad hoc, not notarized. A copy downloaded from the internet is
blocked by Gatekeeper the first time, and has to be allowed in System Settings,
under Privacy & Security.

## Limitations

- In the editor, images appear as their description and tables as monospaced source
  text. Both are rendered in the exported files.
- Files must be encoded in UTF-8.

## Code

| Path | Contents |
|------|----------|
| `src/markdown.rs` | Parsing, and which style each character has |
| `src/edit.rs` | Formatting commands |
| `src/export.rs`, `src/export.css` | HTML export |
| `src/macos/` | AppKit interface, printing and PDF export |

Everything outside of `src/macos/` is platform independent and covered by
`cargo test`, which also runs on Linux.

Built with [objc2](https://github.com/madsmtm/objc2) and
[pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark).
