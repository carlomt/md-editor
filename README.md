# MD Editor

A small native Markdown editor for macOS, written in Rust. It looks and behaves
like TextEdit: one window per document, autosave, versions, tabs, and nothing
else on screen.

## Features

- **Formatted view.** Read and edit the document as it will look: Markdown syntax
  never appears. Bold, headings, lists and links are edited as in a word
  processor, and tables cell by cell.
- **Images** appear in the text, from files next to the document or from the
  internet. Insert them with the button in the bar, or drop them from the Finder:
  they are copied to the folder of the document, unless the settings say otherwise.
  Downloading them can be turned off in the settings.
- **Links** open in the default browser. Those to other Markdown files open in the
  editor.
- **Formatting bar** below the title, as in TextEdit: headings, bold, italic,
  underline, strikethrough, lists, quotes, code, links and tables.
- **Source view**, from the button at the end of the bar or with ⇧⌘T. Shows the plain Markdown source in a monospaced font.
- **Export** to PDF and HTML, from the File menu. The HTML is a single file: local images
  are embedded in it.
- **Printing**, find and replace, spell checking, adjustable text size.
- **Light or dark appearance**, or the one of the system, in the settings (⌘,).
- English and Italian interface.

The file on disk is never reformatted: the editor always works on the original
text and only changes how it is displayed.

Markdown can still be typed: `**`, `# ` or `- ` turn into formatting as soon as
they are complete.

### Tables

Click a cell to edit it. Tab and Shift-Tab move between cells, and Tab in the last
one adds a row; Return goes to the row below and ⌥Return breaks the line. Rows
and columns are added and deleted from Format > Table.

### Shortcuts

They are the same as in TextEdit, wherever the command exists in both.

| Shortcut | Action |
|----------|--------|
| ⌘B, ⌘I, ⌘U | Bold, italic, underline |
| ⌘K | Add link |
| ⌘+, ⌘-, ⌘0 | Text size |
| ⌘F, ⌥⌘F, ⌘G, ⇧⌘G | Find, replace, next, previous |
| ⌘E, ⌘J, ⌘L | Use selection for find, jump to selection, select line |
| ⌘:, ⌘; | Spelling |
| ⇧⌘S, ⌥⇧⌘S, ⇧⌘P, ⌘P | Duplicate, save as, page setup, print |
| ⇧⌘T | Show or hide the source (rich or plain text in TextEdit) |

Only in MD Editor:

| Shortcut | Action |
|----------|--------|
| ⇧⌘X, ⌥⌘K | Strikethrough, code |
| ⌥⌘1, ⌥⌘2, ⌥⌘3, ⌥⌘0 | Heading 1–3, body |
| ⌥⌘T | Show or hide the formatting bar |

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

- The description of an image can only be changed in the source view.
- Text found with ⌘F inside a table is shown by highlighting its cell.
- Some overlaps of styles in the middle of a word cannot be written in Markdown.
  In that case the style is applied to the whole word.
- Fonts, colors and alignment are missing on purpose: Markdown cannot store them.
  Underline is saved as an HTML `<u>` tag, which some Markdown viewers ignore.
- Files must be encoded in UTF-8.

## Code

| Path | Contents |
|------|----------|
| `src/markdown.rs` | Parsing, and which style each character has |
| `src/edit.rs` | Formatting commands |
| `src/wysiwyg.rs` | Editing around the hidden syntax |
| `src/table.rs` | Contents, structure and column widths of tables |
| `src/export.rs`, `src/export.css` | HTML export |
| `src/macos/` | AppKit interface, printing and PDF export |

Everything outside of `src/macos/` is platform independent and covered by
`cargo test`, which also runs on Linux.

Built with [objc2](https://github.com/madsmtm/objc2) and
[pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark).

## License

Copyright © 2026 carlomt

MD Editor is free software: you can redistribute it and modify it under the terms
of the GNU General Public License, version 3 or (at your option) any later
version. Modified versions that you distribute must be under the same license.
See [LICENSE](LICENSE).
