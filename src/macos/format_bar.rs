//! The formatting bar below the title, like the one in TextEdit.

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSButtonType, NSControlSize,
    NSControlStateValueOff, NSControlStateValueOn, NSFont, NSImage, NSLayoutAttribute,
    NSLayoutConstraintOrientation, NSPopUpButton, NSSegmentSwitchTracking, NSSegmentedControl,
    NSStackView, NSStackViewGravity, NSTitlebarAccessoryViewController,
    NSUserInterfaceLayoutOrientation, NSView, NSWindow,
};
use objc2_foundation::{NSArray, NSEdgeInsets, NSPoint, NSRect, NSSize, NSString};

use super::menu::tr;
use crate::edit::Block;

const HEIGHT: f64 = 36.0;

/// What the text at the caret looks like.
#[derive(Default)]
pub struct State {
    pub heading: u8,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub list: Option<Block>,
    pub quote: bool,
    pub source: bool,
}

/// A button, and whether it is on in a given state.
type Toggle = (Retained<NSButton>, fn(&State) -> bool);

pub struct FormatBar {
    controller: Retained<NSTitlebarAccessoryViewController>,
    heading: Retained<NSPopUpButton>,
    views: Retained<NSSegmentedControl>,
    toggles: Vec<Toggle>,
}

impl FormatBar {
    /// Creates the bar and attaches it to the window.
    pub fn new(window: &NSWindow, mtm: MainThreadMarker) -> Self {
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(window.frame().size.width, HEIGHT),
        );
        let stack = NSStackView::initWithFrame(NSStackView::alloc(mtm), frame);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        stack.setAlignment(NSLayoutAttribute::CenterY);
        stack.setSpacing(4.0);
        stack.setEdgeInsets(NSEdgeInsets {
            top: 0.0,
            left: 10.0,
            bottom: 0.0,
            right: 10.0,
        });
        // In a narrow window the last buttons are cut, instead of making the
        // window wider.
        stack.setClippingResistancePriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        stack.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let heading =
            NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), frame, false);
        for level in 0..=6 {
            let title = match level {
                0 => tr("Body", "Corpo").to_string(),
                n => format!("{} {n}", tr("Heading", "Titolo")),
            };
            heading.addItemWithTitle(&NSString::from_str(&title));
            if let Some(item) = heading.lastItem() {
                item.setTag(level);
            }
        }
        heading.setControlSize(NSControlSize::Regular);
        heading.setFont(Some(&NSFont::systemFontOfSize(NSFont::systemFontSize())));
        heading.setRefusesFirstResponder(true);
        heading.setToolTip(Some(&NSString::from_str(tr(
            "Paragraph style",
            "Stile paragrafo",
        ))));
        // SAFETY: the action takes the sender; no target means the responder
        // chain, which includes the document.
        unsafe { heading.setAction(Some(sel!(chooseHeading:))) };
        stack.addView_inGravity(&heading, NSStackViewGravity::Leading);
        stack.setCustomSpacing_afterView(14.0, &heading);

        let mut toggles: Vec<Toggle> = Vec::new();
        let mut toggle = |symbol, title, action, is_on, gap: bool| {
            let button = button(symbol, title, action, mtm);
            button.setButtonType(NSButtonType::PushOnPushOff);
            stack.addView_inGravity(&button, NSStackViewGravity::Leading);
            if gap {
                stack.setCustomSpacing_afterView(14.0, &button);
            }
            toggles.push((button, is_on));
        };
        toggle(
            "bold",
            tr("Bold (⌘B)", "Grassetto (⌘B)"),
            sel!(mdeToggleBold:),
            |s| s.bold,
            false,
        );
        toggle(
            "italic",
            tr("Italic (⌘I)", "Corsivo (⌘I)"),
            sel!(mdeToggleItalic:),
            |s| s.italic,
            false,
        );
        toggle(
            "underline",
            tr("Underline (⌘U)", "Sottolineato (⌘U)"),
            sel!(mdeToggleUnderline:),
            |s| s.underline,
            false,
        );
        toggle(
            "strikethrough",
            tr("Strikethrough (⇧⌘X)", "Barrato (⇧⌘X)"),
            sel!(mdeToggleStrikethrough:),
            |s| s.strike,
            true,
        );
        toggle(
            "list.bullet",
            tr("Bulleted list", "Elenco puntato"),
            sel!(mdeToggleBulletList:),
            |s| s.list == Some(Block::Bullet),
            false,
        );
        toggle(
            "list.number",
            tr("Numbered list", "Elenco numerato"),
            sel!(mdeToggleNumberedList:),
            |s| s.list == Some(Block::Number),
            false,
        );
        toggle(
            "checklist",
            tr("Task list", "Elenco di attività"),
            sel!(mdeToggleTaskList:),
            |s| s.list == Some(Block::Task),
            false,
        );
        toggle(
            "text.quote",
            tr("Quote", "Citazione"),
            sel!(mdeToggleQuote:),
            |s| s.quote,
            true,
        );
        toggle(
            "chevron.left.forwardslash.chevron.right",
            tr("Code (⌥⌘K)", "Codice (⌥⌘K)"),
            sel!(mdeToggleCode:),
            |s| s.code,
            false,
        );
        let link = button("link", tr("Link (⌘K)", "Link (⌘K)"), sel!(insertLink:), mtm);
        stack.addView_inGravity(&link, NSStackViewGravity::Leading);
        let image = button(
            "photo",
            tr("Insert image", "Inserisci immagine"),
            sel!(mdeInsertImage:),
            mtm,
        );
        stack.addView_inGravity(&image, NSStackViewGravity::Leading);
        let table = button(
            "tablecells",
            tr("Insert table", "Inserisci tabella"),
            sel!(mdeInsertTable:),
            mtm,
        );
        stack.addView_inGravity(&table, NSStackViewGravity::Leading);

        for (symbol, title, action) in [
            (
                "textformat.size.smaller",
                tr("Smaller text (⌘-)", "Testo più piccolo (⌘-)"),
                sel!(zoomOut:),
            ),
            (
                "textformat.size.larger",
                tr("Larger text (⌘+)", "Testo più grande (⌘+)"),
                sel!(zoomIn:),
            ),
        ] {
            let button = button(symbol, title, action, mtm);
            stack.addView_inGravity(&button, NSStackViewGravity::Trailing);
        }
        // SAFETY: the action takes the sender.
        let views = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&[
                    NSString::from_str(tr("Formatted", "Formattato")),
                    NSString::from_str(tr("Source", "Sorgente")),
                ]),
                NSSegmentSwitchTracking::SelectOne,
                None,
                Some(sel!(mdeChooseView:)),
                mtm,
            )
        };
        views.setRefusesFirstResponder(true);
        views.setToolTip(Some(&NSString::from_str(tr(
            "Switch between formatted text and Markdown source (⇧⌘T)",
            "Passa dal testo formattato al sorgente Markdown e viceversa (⇧⌘T)",
        ))));
        stack.addView_inGravity(&views, NSStackViewGravity::Trailing);

        let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
        container.addSubview(&stack);
        let controller = NSTitlebarAccessoryViewController::new(mtm);
        controller.setView(&container);
        controller.setLayoutAttribute(NSLayoutAttribute::Bottom);
        window.addTitlebarAccessoryViewController(&controller);

        FormatBar {
            controller,
            heading,
            views,
            toggles,
        }
    }

    pub fn update(&self, state: &State) {
        self.heading.selectItemWithTag(state.heading.into());
        self.views.setSelectedSegment(state.source.into());
        for (button, is_on) in &self.toggles {
            button.setState(if is_on(state) {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
    }

    pub fn set_hidden(&self, hidden: bool) {
        self.controller.setHidden(hidden);
    }
}

fn button(symbol: &str, title: &str, action: Sel, mtm: MainThreadMarker) -> Retained<NSButton> {
    let title = NSString::from_str(title);
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        Some(&title),
    );
    // SAFETY: every action takes the sender; no target means the responder
    // chain, which includes the document.
    let button = unsafe {
        match image {
            Some(image) => NSButton::buttonWithImage_target_action(&image, None, Some(action), mtm),
            None => NSButton::buttonWithTitle_target_action(&title, None, Some(action), mtm),
        }
    };
    button.setBezelStyle(NSBezelStyle::AccessoryBar);
    button.setShowsBorderOnlyWhileMouseInside(true);
    button.setRefusesFirstResponder(true);
    button.setToolTip(Some(&title));
    button
}
