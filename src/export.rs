//! Markdown to standalone HTML. The PDF export prints this same page.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use pulldown_cmark::{CowStr, Event, Parser, Tag, TagEnd, html};

use crate::markdown::{Slugs, options};

/// Renders a complete page with an embedded style sheet.
///
/// Images with a path relative to `folder` are embedded, so the result is a
/// single file that can be moved or sent as it is.
pub fn to_html(markdown: &str, title: &str, folder: Option<&Path>) -> String {
    let mut events: Vec<Event> = Parser::new_ext(markdown, options()).collect();
    add_heading_ids(&mut events);
    if let Some(folder) = folder {
        for event in &mut events {
            if let Event::Start(Tag::Image { dest_url, .. }) = event
                && let Some(data) = embed_image(folder, dest_url)
            {
                *dest_url = CowStr::from(data);
            }
        }
    }
    let mut body = String::new();
    html::push_html(&mut body, events.into_iter());

    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<style>\n{}</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        escape(title),
        include_str!("export.css"),
    )
}

/// Gives headings an id, so that links to `#section` work.
fn add_heading_ids(events: &mut [Event]) {
    let mut slugs = Slugs::default();
    let mut open = None;
    let mut text = String::new();
    for i in 0..events.len() {
        match &events[i] {
            Event::Start(Tag::Heading { .. }) => {
                open = Some(i);
                text.clear();
            }
            Event::Text(t) | Event::Code(t) if open.is_some() => text.push_str(t),
            Event::End(TagEnd::Heading(_)) => {
                let slug = slugs.unique(&text);
                if let Some(start) = open.take()
                    && let Event::Start(Tag::Heading { id, .. }) = &mut events[start]
                {
                    *id = Some(slug.into());
                }
            }
            _ => {}
        }
    }
}

/// The file that a relative or absolute path in a document refers to.
pub fn local_path(folder: Option<&Path>, url: &str) -> Option<PathBuf> {
    let path = match url.strip_prefix("file://") {
        Some(path) => path,
        None if url.contains("://") || url.starts_with("data:") || url.is_empty() => return None,
        None => url,
    };
    let path = PathBuf::from(percent_decode(path));
    if path.is_absolute() {
        Some(path)
    } else {
        Some(folder?.join(path))
    }
}

/// Type of an image file, from its extension. `None` for other files.
pub fn mime_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// Copies a file to a folder, and returns the path of the copy.
///
/// Files that are already there, or in a folder inside of it, stay where they
/// are. Nothing is ever overwritten: a different file with the same name makes
/// the copy get a number.
pub fn copy_into(folder: &Path, file: &Path) -> io::Result<PathBuf> {
    if file.canonicalize()?.starts_with(folder.canonicalize()?) {
        return Ok(file.to_path_buf());
    }
    let data = fs::read(file)?;
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let extension = file
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut number = 0;
    loop {
        let name = match number {
            0 => format!("{stem}{extension}"),
            n => format!("{stem}-{n}{extension}"),
        };
        let path = folder.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut copy) => {
                if let Err(error) = copy.write_all(&data) {
                    // Half a file is of no use.
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&path).is_ok_and(|old| old == data) {
                    return Ok(path);
                }
                number += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Markdown for an image file. The path is relative to the folder of the
/// document, unless they have little in common.
pub fn image_markdown(file: &Path, folder: Option<&Path>) -> String {
    let mut path = file.to_string_lossy().into_owned();
    if let Some(folder) = folder {
        let from: Vec<_> = folder.components().collect();
        let to: Vec<_> = file.components().collect();
        let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
        // More than the root, `Users` and the home folder.
        if common > 3 || common == from.len() {
            let up = std::iter::repeat_n("..".into(), from.len() - common);
            let down = to[common..]
                .iter()
                .map(|c| c.as_os_str().to_string_lossy().into_owned());
            path = up.chain(down).collect::<Vec<String>>().join("/");
        }
    }
    let mut url = String::new();
    for c in path.chars() {
        match c {
            ' ' | '(' | ')' | '<' | '>' | '%' | '#' | '?' | '|' | '\\' | '*' | '_' | '`' => {
                url.push_str(&format!("%{:02X}", c as u32));
            }
            c => url.push(c),
        }
    }
    let alt: String = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| if "[]\\|`*_<>".contains(c) { ' ' } else { c })
        .collect();
    format!("![{}]({url})", alt.trim())
}

fn embed_image(folder: &Path, url: &str) -> Option<String> {
    let path = local_path(Some(folder), url)?;
    let mime = mime_type(&path)?;
    let data = fs::read(path).ok()?;
    Some(format!("data:{mime};base64,{}", base64(&data)))
}

pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|&b| (b as char).to_digit(16));
        if bytes[i] == b'%'
            && let (Some(a), Some(b)) = (hex(i + 1), hex(i + 2))
        {
            out.push((a * 16 + b) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let byte = |i: usize| u32::from(*chunk.get(i).unwrap_or(&0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(bits >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_is_complete() {
        let page = to_html("# A & b\n\n- [x] c\n\n|a|\n|-|\n|1|\n", "<t>", None);
        assert!(page.starts_with("<!DOCTYPE html>"));
        assert!(page.contains("<title>&lt;t&gt;</title>"));
        assert!(page.contains("<h1 id=\"a--b\">A &amp; b</h1>"));
        assert!(page.contains("type=\"checkbox\""));
        assert!(page.contains("<table>"));
    }

    #[test]
    fn front_matter_is_not_exported() {
        assert!(!to_html("---\nkey: secret\n---\n\nx", "t", None).contains("secret"));
    }

    #[test]
    fn local_images_are_embedded() {
        let dir = std::env::temp_dir().join("md-editor-export-test");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a b.png"), b"abcd").unwrap();
        let page = to_html(
            "![x](a%20b.png) ![y](no.png) ![z](https://e.x/i.png)",
            "t",
            Some(&dir),
        );
        assert!(page.contains("src=\"data:image/png;base64,YWJjZA==\""));
        assert!(page.contains("src=\"no.png\""));
        assert!(page.contains("src=\"https://e.x/i.png\""));
    }

    #[test]
    fn copies_never_overwrite() {
        let root = std::env::temp_dir().join(format!("md-editor-copy-{}", std::process::id()));
        let (from, to) = (root.join("from"), root.join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(to.join("img")).unwrap();
        let file = from.join("a.b.png");
        let copy = || copy_into(&to, &file).unwrap();

        fs::write(&file, b"one").unwrap();
        assert_eq!(copy(), to.join("a.b.png"));
        assert_eq!(copy(), to.join("a.b.png")); // The same image again.
        fs::write(&file, b"two").unwrap();
        assert_eq!(copy(), to.join("a.b-1.png"));
        assert_eq!(copy(), to.join("a.b-1.png"));
        assert_eq!(fs::read(to.join("a.b.png")).unwrap(), b"one");
        assert_eq!(fs::read(to.join("a.b-1.png")).unwrap(), b"two");

        let inside = to.join("img/x.png");
        fs::write(&inside, b"x").unwrap();
        assert_eq!(copy_into(&to, &inside).unwrap(), inside);
        assert!(copy_into(&to, &from.join("missing.png")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn image_paths_are_relative_when_they_can() {
        let f = |file: &str, folder: Option<&str>| {
            image_markdown(Path::new(file), folder.map(Path::new))
        };
        let folder = Some("/Users/c/docs/notes");
        assert_eq!(
            f("/Users/c/docs/notes/a b.png", folder),
            "![a b](a%20b.png)"
        );
        assert_eq!(
            f("/Users/c/docs/img/x(1).png", folder),
            "![x(1)](../img/x%281%29.png)"
        );
        assert_eq!(
            f("/Users/c/Desktop/x.png", folder),
            "![x](/Users/c/Desktop/x.png)"
        );
        assert_eq!(f("/Users/c/x.png", Some("/Users/c")), "![x](x.png)");
        assert_eq!(f("/x/a_b.png", None), "![a b](/x/a%5Fb.png)");
        // And they lead back to the file.
        let back = local_path(Some(Path::new("/d/e/f/g")), "../x%281%29.png").unwrap();
        assert_eq!(back, Path::new("/d/e/f/g/../x(1).png"));
    }

    #[test]
    fn paths() {
        let folder = Some(Path::new("/d"));
        let path = |url| local_path(folder, url).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(path("a%20b.png").as_deref(), Some("/d/a b.png"));
        assert_eq!(path("/x.png").as_deref(), Some("/x.png"));
        assert_eq!(path("file:///x.png").as_deref(), Some("/x.png"));
        assert_eq!(path("https://e.x/i.png"), None);
        assert_eq!(local_path(None, "a.png"), None);
    }

    #[test]
    fn base64_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b%C3%A8%"), "a bè%");
    }
}
