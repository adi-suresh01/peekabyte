//! The strip of tabs above the content. One view draws every tab.

use std::cell::{Cell, RefCell};

use mdview_core::tabs::TabId;
use mdview_core::theme::{DARK_MODERN, Rgba};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSEvent, NSFont, NSFontAttributeName, NSFontManager, NSFontTraitMask, NSForegroundColorAttributeName,
    NSRectClip, NSRectFill, NSStringDrawing, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

use crate::render::color;

pub const HEIGHT: f64 = 35.0;
const FONT_SIZE: f64 = 13.0;
const HINT_SIZE: f64 = 11.5;
const LEFT: f64 = 12.0;
const HINT_GAP: f64 = 6.0;
/// Room for the close button, including the space around it.
const CLOSE: f64 = 30.0;
const MIN_WIDTH: f64 = 110.0;

pub enum TabEvent {
    Activate(TabId),
    Keep(TabId),
    Close(TabId),
}

#[derive(Clone, PartialEq)]
pub struct TabLabel {
    pub id: TabId,
    pub name: String,
    /// Folder name, shown when two open files share a name.
    pub hint: Option<String>,
    pub temporary: bool,
    pub active: bool,
    /// Has edits that are not saved, shown as a dot.
    pub dirty: bool,
    /// Gone from disk, shown struck through.
    pub deleted: bool,
}

type Handler = Box<dyn Fn(TabEvent)>;

#[derive(Default)]
pub struct State {
    labels: RefCell<Vec<TabLabel>>,
    /// Distance scrolled to the right.
    scroll: Cell<f64>,
    mouse: Cell<Option<NSPoint>>,
    handler: RefCell<Option<Handler>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MdviewTabBar"]
    #[ivars = State]
    pub struct TabBar;

    impl TabBar {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let Some((id, rect)) = self.tab_at(at) else { return };
            self.send(match () {
                () if contains(close_rect(rect), at) => TabEvent::Close(id),
                () if event.clickCount() == 2 => TabEvent::Keep(id),
                () => TabEvent::Activate(id),
            });
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            if let (2, Some((id, _))) = (event.buttonNumber(), self.tab_at(at)) {
                self.send(TabEvent::Close(id));
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.ivars().mouse.set(Some(self.convertPoint_fromView(event.locationInWindow(), None)));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.ivars().mouse.set(None);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let (x, y) = (event.scrollingDeltaX(), event.scrollingDeltaY());
            self.scroll_to(self.ivars().scroll.get() - if x.abs() > y.abs() { x } else { y });
        }
    }
);

impl TabBar {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(State::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        this
    }

    pub fn on_event(&self, handler: impl Fn(TabEvent) + 'static) {
        *self.ivars().handler.borrow_mut() = Some(Box::new(handler));
    }

    pub fn set_labels(&self, labels: Vec<TabLabel>) {
        if *self.ivars().labels.borrow() == labels {
            return;
        }
        *self.ivars().labels.borrow_mut() = labels;
        self.reveal_active();
        self.setNeedsDisplay(true);
    }

    fn send(&self, event: TabEvent) {
        if let Some(handler) = &*self.ivars().handler.borrow() {
            handler(event);
        }
    }

    /// Where each tab is, before scrolling.
    fn rects(&self) -> Vec<NSRect> {
        let mut x = 0.0;
        let labels = self.ivars().labels.borrow();
        let place = |label: &TabLabel| {
            let hint = label.hint.as_ref().map_or(0.0, |h| HINT_GAP + text_width(h, HINT_SIZE, false));
            let width = (LEFT + text_width(&label.name, FONT_SIZE, label.temporary) + hint + CLOSE).max(MIN_WIDTH);
            let rect = NSRect::new(NSPoint::new(x, 0.0), NSSize::new(width.ceil(), HEIGHT));
            x += width.ceil();
            rect
        };
        labels.iter().map(place).collect()
    }

    fn visible_rects(&self) -> Vec<NSRect> {
        let scroll = self.ivars().scroll.get();
        let mut rects = self.rects();
        rects.iter_mut().for_each(|r| r.origin.x -= scroll);
        rects
    }

    fn tab_at(&self, at: NSPoint) -> Option<(TabId, NSRect)> {
        let i = self.visible_rects().iter().position(|&r| contains(r, at))?;
        Some((self.ivars().labels.borrow()[i].id, self.visible_rects()[i]))
    }

    fn scroll_to(&self, x: f64) {
        let total = self.rects().last().map_or(0.0, |r| r.max().x);
        let furthest = (total - self.bounds().size.width).max(0.0);
        self.ivars().scroll.set(x.clamp(0.0, furthest));
        self.setNeedsDisplay(true);
    }

    fn reveal_active(&self) {
        let active = self.ivars().labels.borrow().iter().position(|l| l.active);
        let Some(rect) = active.map(|i| self.rects()[i]) else { return self.scroll_to(0.0) };
        let (left, width) = (self.ivars().scroll.get(), self.bounds().size.width);
        self.scroll_to(left.clamp((rect.max().x - width).min(rect.origin.x), rect.origin.x));
    }

    fn draw(&self) {
        let bounds = self.bounds();
        NSRectClip(bounds);
        fill(bounds, DARK_MODERN.sidebar_bg);
        let line = |x, y, w, h, c| fill(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), c);
        line(0.0, HEIGHT - 1.0, bounds.size.width, 1.0, DARK_MODERN.border);
        let mouse = self.ivars().mouse.get();
        for (label, rect) in self.ivars().labels.borrow().iter().zip(self.visible_rects()) {
            let hovered = mouse.is_some_and(|m| contains(rect, m));
            let (x, width) = (rect.origin.x, rect.size.width);
            if label.active || hovered {
                let height = if label.active { HEIGHT } else { HEIGHT - 1.0 };
                line(x, 0.0, width, height, DARK_MODERN.content_bg);
            }
            if label.active {
                line(x, 0.0, width, 1.0, DARK_MODERN.accent);
            }
            line(x + width - 1.0, 0.0, 1.0, HEIGHT, DARK_MODERN.border);

            let text = if label.active { DARK_MODERN.tab_active_text } else { DARK_MODERN.tab_inactive_text };
            let end = draw_text(&label.name, x + LEFT, HEIGHT / 2.0, FONT_SIZE, label.temporary, text);
            if label.deleted {
                line(x + LEFT, (HEIGHT / 2.0).round(), end - x - LEFT, 1.0, text);
            }
            if let Some(hint) = &label.hint {
                draw_text(hint, end + HINT_GAP, HEIGHT / 2.0, HINT_SIZE, false, DARK_MODERN.tab_inactive_text);
            }
            let button = close_rect(rect);
            if label.dirty && !mouse.is_some_and(|m| contains(button, m)) {
                color(text).set();
                let dot = NSRect::new(
                    NSPoint::new(button.origin.x + button.size.width / 2.0 - 4.0, button.origin.y + button.size.height / 2.0 - 4.0),
                    NSSize::new(8.0, 8.0),
                );
                NSBezierPath::bezierPathWithOvalInRect(dot).fill();
            } else if label.active || hovered {
                if mouse.is_some_and(|m| contains(button, m)) {
                    color(DARK_MODERN.inline_code_bg).set();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(button, 5.0, 5.0).fill();
                }
                draw_cross(button, text);
            }
        }
    }
}

fn close_rect(tab: NSRect) -> NSRect {
    NSRect::new(NSPoint::new(tab.max().x - 25.0, 7.5), NSSize::new(20.0, 20.0))
}

fn contains(r: NSRect, at: NSPoint) -> bool {
    (r.min().x..r.max().x).contains(&at.x) && (r.min().y..r.max().y).contains(&at.y)
}

fn fill(rect: NSRect, c: Rgba) {
    color(c).set();
    NSRectFill(rect);
}

fn draw_cross(button: NSRect, c: Rgba) {
    color(c).set();
    let (mid, arm) = (button.mid(), 3.5);
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(1.0);
    for (dx, dy) in [(arm, arm), (arm, -arm)] {
        path.moveToPoint(NSPoint::new(mid.x - dx, mid.y - dy));
        path.lineToPoint(NSPoint::new(mid.x + dx, mid.y + dy));
    }
    path.stroke();
}

/// Draws one line, centered in the strip, and returns where it ends.
/// Draws one line of text around the height `middle`, and returns where it ends.
pub fn draw_text(text: &str, x: f64, middle: f64, size: f64, italic: bool, c: Rgba) -> f64 {
    let attributes = text_attributes(size, italic, c);
    let text = NSString::from_str(text);
    let measured = unsafe { text.sizeWithAttributes(Some(&attributes)) };
    let y = (middle - measured.height / 2.0).round();
    unsafe { text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attributes)) };
    x + measured.width
}

fn text_width(text: &str, size: f64, italic: bool) -> f64 {
    let attributes = text_attributes(size, italic, DARK_MODERN.text);
    unsafe { NSString::from_str(text).sizeWithAttributes(Some(&attributes)) }.width
}

fn text_attributes(size: f64, italic: bool, c: Rgba) -> Retained<NSDictionary<NSString, AnyObject>> {
    let mut font = NSFont::systemFontOfSize(size);
    if italic {
        let mtm = MainThreadMarker::new().expect("drawing happens on the main thread");
        font = NSFontManager::sharedFontManager(mtm).convertFont_toHaveTrait(&font, NSFontTraitMask::ItalicFontMask);
    }
    let font: Retained<AnyObject> = font.into_super().into_super();
    let c: Retained<AnyObject> = color(c).into_super().into_super();
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    NSDictionary::from_retained_objects(&keys, &[font, c])
}
