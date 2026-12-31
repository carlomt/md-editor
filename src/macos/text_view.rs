//! An `NSTextView` that also draws bullets, checkboxes, rules and blocks.

use std::cell::RefCell;
use std::ops::Range;
use std::ptr;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSLayoutManager, NSLineCapStyle, NSTextContainer, NSTextStorage,
    NSTextView,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize};

use super::theme;
use crate::markdown::Decoration;

pub type Decorations = Vec<(Range<usize>, Decoration)>;

pub struct Ivars {
    /// The view does not keep its storage alive when it is given a container.
    storage: Retained<NSTextStorage>,
    decorations: RefCell<Decorations>,
}

define_class!(
    // SAFETY: the designated initializer is called, and the only overridden
    // method calls super.
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MDEEditorView"]
    #[ivars = Ivars]
    pub struct EditorView;

    impl EditorView {
        #[unsafe(method(drawViewBackgroundInRect:))]
        fn draw_view_background(&self, rect: NSRect) {
            let _: () = unsafe { msg_send![super(self), drawViewBackgroundInRect: rect] };
            self.draw_decorations(rect);
        }
    }
);

impl EditorView {
    pub fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        // Building the text system by hand selects TextKit 1, whose layout
        // manager is needed to place the decorations.
        let storage = NSTextStorage::new();
        let layout = NSLayoutManager::new();
        storage.addLayoutManager(&layout);
        let container = NSTextContainer::initWithSize(
            <NSTextContainer as objc2::AnyThread>::alloc(),
            NSSize::new(frame.size.width, 1.0e7),
        );
        container.setWidthTracksTextView(true);
        layout.addTextContainer(&container);

        let this = Self::alloc(mtm).set_ivars(Ivars {
            storage,
            decorations: RefCell::default(),
        });
        // SAFETY: this is the designated initializer of NSTextView.
        unsafe { msg_send![super(this), initWithFrame: frame, textContainer: &*container] }
    }

    pub fn storage(&self) -> &NSTextStorage {
        &self.ivars().storage
    }

    pub fn set_decorations(&self, decorations: Decorations) {
        self.ivars().decorations.replace(decorations);
        self.setNeedsDisplay(true);
    }

    fn draw_decorations(&self, dirty: NSRect) {
        // SAFETY: called on the main thread, with the text system set up in `new`.
        let parts = unsafe { (self.layoutManager(), self.textContainer()) };
        let (Some(layout), Some(container)) = parts else {
            return;
        };
        let decorations = self.ivars().decorations.borrow();
        let length = self.storage().length();
        let origin = self.textContainerOrigin();
        let left = origin.x + container.lineFragmentPadding();
        let width = container.size().width - 2.0 * container.lineFragmentPadding();

        let area = NSRect::new(
            NSPoint::new(dirty.origin.x - origin.x, dirty.origin.y - origin.y),
            dirty.size,
        );
        let glyphs = layout.glyphRangeForBoundingRect_inTextContainer(area, &container);
        // SAFETY: the out pointers may be null.
        let shown =
            unsafe { layout.characterRangeForGlyphRange_actualGlyphRange(glyphs, ptr::null_mut()) };

        for (range, kind) in decorations.iter() {
            // Between an edit and the next restyle, positions can be stale.
            if range.is_empty()
                || range.end > length
                || range.end < shown.location
                || range.start > shown.location + shown.length
            {
                continue;
            }
            // SAFETY: the range was just checked and the out pointer may be null.
            let glyphs = unsafe {
                layout.glyphRangeForCharacterRange_actualCharacterRange(
                    NSRange::from(range.clone()),
                    ptr::null_mut(),
                )
            };
            let mut bounds = layout.boundingRectForGlyphRange_inTextContainer(glyphs, &container);
            bounds.origin.x += origin.x;
            bounds.origin.y += origin.y;
            let middle = bounds.origin.y + bounds.size.height / 2.0;

            match kind {
                Decoration::CodeBlock => {
                    theme::code_background().setFill();
                    let rect = NSRect::new(
                        NSPoint::new(left, bounds.origin.y - 4.0),
                        NSSize::new(width, bounds.size.height + 8.0),
                    );
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0).fill();
                }
                Decoration::Quote => {
                    NSColor::tertiaryLabelColor().setFill();
                    let rect = NSRect::new(
                        NSPoint::new(left, bounds.origin.y),
                        NSSize::new(3.0, bounds.size.height),
                    );
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 1.5, 1.5).fill();
                }
                Decoration::Rule => {
                    NSColor::separatorColor().setFill();
                    let rect =
                        NSRect::new(NSPoint::new(left, middle.floor()), NSSize::new(width, 1.0));
                    NSBezierPath::fillRect(rect);
                }
                Decoration::Bullet => {
                    NSColor::secondaryLabelColor().setFill();
                    let d = (bounds.size.height * 0.28).round();
                    let rect = NSRect::new(
                        NSPoint::new(bounds.origin.x, middle - d / 2.0 + 1.0),
                        NSSize::new(d, d),
                    );
                    NSBezierPath::bezierPathWithOvalInRect(rect).fill();
                }
                Decoration::Checkbox(done) => draw_checkbox(bounds, *done),
            }
        }
    }
}

fn draw_checkbox(bounds: NSRect, done: bool) {
    let side = (bounds.size.height * 0.62).round();
    let x = bounds.origin.x;
    let y = (bounds.origin.y + (bounds.size.height - side) / 2.0).round() + 0.5;
    let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(side, side));
    let square = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
    if !done {
        NSColor::secondaryLabelColor().setStroke();
        square.stroke();
        return;
    }
    NSColor::controlAccentColor().setFill();
    square.fill();
    // The view is flipped: y grows downwards.
    let at = |fx: f64, fy: f64| NSPoint::new(x + side * fx, y + side * fy);
    let tick = NSBezierPath::new();
    tick.moveToPoint(at(0.25, 0.52));
    tick.lineToPoint(at(0.43, 0.70));
    tick.lineToPoint(at(0.75, 0.32));
    tick.setLineWidth(1.5);
    tick.setLineCapStyle(NSLineCapStyle::Round);
    NSColor::whiteColor().setStroke();
    tick.stroke();
}
