//! Maps Markdown styles to AppKit text attributes.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBackgroundColorAttributeName, NSColor, NSFont, NSFontAttributeName, NSFontManager,
    NSFontTraitMask, NSFontWeightRegular, NSFontWeightSemibold, NSForegroundColorAttributeName,
    NSKernAttributeName, NSLinkAttributeName, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSStrikethroughStyleAttributeName, NSStringDrawing,
    NSUnderlineStyleAttributeName,
};
use objc2_foundation::{NSAttributedStringKey, NSMutableDictionary, NSNumber, NSString, ns_string};

use crate::markdown::{ListMarker, Paragraph, Style, flag};

pub type Attributes = NSMutableDictionary<NSAttributedStringKey, AnyObject>;

pub const DEFAULT_SIZE: f64 = 15.0;

pub const LINE_HEIGHT: f64 = 1.2;
const LIST_INDENT: f64 = 24.0;
const QUOTE_INDENT: f64 = 18.0;
const CODE_INDENT: f64 = 12.0;

pub fn set(attributes: &Attributes, key: &'static NSAttributedStringKey, value: &AnyObject) {
    // SAFETY: attribute names are immutable strings, and every caller passes
    // the type of value documented for its key.
    unsafe {
        let _: () = objc2::msg_send![attributes, setObject: value, forKey: key];
    }
}

/// Private attribute with the height of an image.
pub fn image_height() -> &'static NSAttributedStringKey {
    ns_string!("MDEImageHeight")
}

/// Attributes of the source view: one plain monospaced font.
pub fn source(size: f64) -> Retained<Attributes> {
    let attributes = Attributes::new();
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineHeightMultiple(LINE_HEIGHT);
    // SAFETY: the statics are valid AppKit constants.
    unsafe {
        let font = NSFont::monospacedSystemFontOfSize_weight(size - 1.0, NSFontWeightRegular);
        set(&attributes, NSFontAttributeName, &font);
        set(
            &attributes,
            NSForegroundColorAttributeName,
            &NSColor::textColor(),
        );
        set(&attributes, NSParagraphStyleAttributeName, &paragraph);
    }
    attributes
}

/// Attributes of the formatted view.
pub fn formatted(style: &Style, size: f64, mtm: MainThreadMarker) -> Retained<Attributes> {
    let attributes = Attributes::new();
    // SAFETY: the statics are valid AppKit constants.
    unsafe {
        set(&attributes, NSFontAttributeName, &font(style, size, mtm));
        set(&attributes, NSForegroundColorAttributeName, &color(style));
        set(
            &attributes,
            NSParagraphStyleAttributeName,
            &paragraph_style(&style.paragraph, size),
        );
        if style.has(flag::COLLAPSED) {
            return attributes;
        }
        if style.has(flag::IMAGE) {
            // The character is as wide as the image, and the layout manager
            // makes the line as tall.
            set(
                &attributes,
                NSKernAttributeName,
                &NSNumber::new_f64(style.room.0.into()),
            );
            set(
                &attributes,
                image_height(),
                &NSNumber::new_f64(style.room.1.into()),
            );
        } else if style.has(flag::CODE) {
            set(
                &attributes,
                NSBackgroundColorAttributeName,
                &code_background(),
            );
        }
        if style.has(flag::STRIKE) {
            set(
                &attributes,
                NSStrikethroughStyleAttributeName,
                &NSNumber::new_isize(1),
            );
        }
        if style.has(flag::UNDERLINE) {
            set(
                &attributes,
                NSUnderlineStyleAttributeName,
                &NSNumber::new_isize(1),
            );
        }
        if let Some(link) = &style.link
            && !style.has(flag::DIM)
        {
            set(&attributes, NSLinkAttributeName, &NSString::from_str(link));
        }
    }
    attributes
}

pub fn code_background() -> Retained<NSColor> {
    NSColor::labelColor().colorWithAlphaComponent(0.06)
}

fn color(style: &Style) -> Retained<NSColor> {
    if style.has(flag::COLLAPSED | flag::INVISIBLE) {
        NSColor::clearColor()
    } else if style.has(flag::DIM) {
        NSColor::tertiaryLabelColor()
    } else if style.paragraph.quote > 0 {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::textColor()
    }
}

fn font(style: &Style, size: f64, mtm: MainThreadMarker) -> Retained<NSFont> {
    if style.has(flag::COLLAPSED | flag::IMAGE) {
        // Zero would mean "default size".
        return NSFont::systemFontOfSize(0.01);
    }
    let size = size
        * match style.paragraph.heading {
            1 => 1.8,
            2 => 1.45,
            3 => 1.2,
            _ => 1.0,
        };
    let bold = style.has(flag::BOLD) || style.paragraph.heading > 0;
    // SAFETY: the statics are valid AppKit constants.
    let font = unsafe {
        let weight = if bold {
            NSFontWeightSemibold
        } else {
            NSFontWeightRegular
        };
        if style.has(flag::MONO) {
            NSFont::monospacedSystemFontOfSize_weight(size * 0.9, weight)
        } else {
            NSFont::systemFontOfSize_weight(size, weight)
        }
    };
    if style.has(flag::ITALIC) {
        NSFontManager::sharedFontManager(mtm)
            .convertFont_toHaveTrait(&font, NSFontTraitMask::ItalicFontMask)
    } else {
        font
    }
}

/// Indentation due to lists and quotes.
pub fn block_indent(p: &Paragraph) -> f64 {
    f64::from(p.quote) * QUOTE_INDENT + f64::from(p.list) * LIST_INDENT
}

fn paragraph_style(p: &Paragraph, size: f64) -> Retained<NSMutableParagraphStyle> {
    let mut indent = block_indent(p);
    if p.code {
        indent += CODE_INDENT;
    }
    // The marker hangs to the left, so that wrapped lines align with the text.
    let marker = match p.marker {
        ListMarker::None => 0.0,
        ListMarker::Bullet => width("- ", size),
        ListMarker::Number(n) => width(&format!("{}. ", "0".repeat(n as usize - 2)), size),
        ListMarker::Task => width("[x] ", size),
    };
    let style = NSMutableParagraphStyle::new();
    if p.space > 0 {
        // The first line of a drawn table is as tall as the table.
        style.setMinimumLineHeight(p.space.into());
        style.setMaximumLineHeight(p.space.into());
        return style;
    }
    style.setLineHeightMultiple(LINE_HEIGHT);
    style.setHeadIndent(indent);
    style.setFirstLineHeadIndent((indent - marker).max(0.0));
    if p.code {
        style.setTailIndent(-CODE_INDENT);
    }
    style
}

fn width(text: &str, size: f64) -> f64 {
    let attributes = Attributes::new();
    // SAFETY: the static is a valid AppKit constant.
    unsafe {
        set(
            &attributes,
            NSFontAttributeName,
            &NSFont::systemFontOfSize(size),
        );
    }
    text_width(text, &attributes)
}

pub fn text_width(text: &str, attributes: &Attributes) -> f64 {
    // SAFETY: attributes are only built in this module and in `table_view`,
    // with the documented values.
    unsafe {
        NSString::from_str(text)
            .sizeWithAttributes(Some(attributes))
            .width
    }
}

/// Approximate height of a line of body text.
pub fn line_height(size: f64) -> f64 {
    (size * 1.18 * LINE_HEIGHT).ceil()
}

/// Space at the sides of a label.
pub const LABEL_PAD: f64 = 8.0;

/// Attributes of the label drawn in place of an image.
pub fn label() -> Retained<Attributes> {
    let attributes = Attributes::new();
    // SAFETY: the statics are valid AppKit constants.
    unsafe {
        set(
            &attributes,
            NSFontAttributeName,
            &NSFont::systemFontOfSize(12.0),
        );
        set(
            &attributes,
            NSForegroundColorAttributeName,
            &NSColor::secondaryLabelColor(),
        );
    }
    attributes
}

/// Size of a label, in points.
pub fn label_size(text: &str, limit: f64) -> (u32, u32) {
    let width = text_width(text, &label()).ceil() + 2.0 * LABEL_PAD;
    (width.min(limit).max(1.0) as u32, 20)
}
