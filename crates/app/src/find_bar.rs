//! The box for finding text in the open file, and replacing it in raw text.

use std::cell::OnceCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBezelStyle, NSBezierPath, NSButton, NSControl, NSControlTextEditingDelegate, NSCursor,
    NSEventModifierFlags, NSFocusRingType, NSFont, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSTextView, NSView,
};
use objc2_foundation::{NSNotification, NSPoint, NSRect, NSSize, NSString, ns_string};
use peekabyte_core::theme::theme;

use crate::render::color;
use crate::sidebar::icon_button;

const WIDTH: f64 = 480.0;
/// Height of the row to find with, and what the row to replace with adds.
pub const ROW: f64 = 46.0;
const SECOND_ROW: f64 = 38.0;
const EDGE: f64 = 8.0;
const INPUT: f64 = 30.0;
const BUTTON: f64 = 30.0;
const COUNT: f64 = 124.0;
const FONT_SIZE: f64 = 14.0;

pub enum FindEvent {
    /// The query is a different one.
    Changed,
    /// To the next match, or the one before.
    Step(isize),
    Replace,
    ReplaceAll,
    Close,
}

pub struct State {
    query: OnceCell<Retained<NSTextField>>,
    /// Only there when the text can be changed.
    replacement: OnceCell<Retained<NSTextField>>,
    count: OnceCell<Retained<NSTextField>>,
    on_event: Box<dyn Fn(FindEvent)>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteFindBar"]
    #[ivars = State]
    pub struct FindBar;

    unsafe impl NSObjectProtocol for FindBar {}

    unsafe impl NSControlTextEditingDelegate for FindBar {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, notification: &NSNotification) {
            let field = notification.object();
            if field.is_some_and(|f| std::ptr::eq(Retained::as_ptr(&f).cast(), self.query_field())) {
                self.send(FindEvent::Changed);
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, control: &NSControl, _: &NSTextView, command: Sel) -> bool {
            let shift = NSApplication::sharedApplication(self.mtm())
                .currentEvent()
                .is_some_and(|e| e.modifierFlags().contains(NSEventModifierFlags::Shift));
            let event = self.event_for(control, command, shift);
            let is_ours = event.is_some();
            if let Some(event) = event {
                self.send(event);
            }
            is_ours
        }
    }

    unsafe impl NSTextFieldDelegate for FindBar {}

    impl FindBar {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            self.draw();
        }

        /// The text below would show its own pointer.
        #[unsafe(method(resetCursorRects))]
        fn set_pointer(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::arrowCursor());
        }

        /// Clicks must not reach the text below.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _: &AnyObject) {}

        #[unsafe(method(goUp:))]
        fn go_up(&self, _: Option<&AnyObject>) {
            self.send(FindEvent::Step(-1));
        }

        #[unsafe(method(goDown:))]
        fn go_down(&self, _: Option<&AnyObject>) {
            self.send(FindEvent::Step(1));
        }

        #[unsafe(method(replaceOne:))]
        fn replace_one(&self, _: Option<&AnyObject>) {
            self.send(FindEvent::Replace);
        }

        #[unsafe(method(replaceAll:))]
        fn replace_all(&self, _: Option<&AnyObject>) {
            self.send(FindEvent::ReplaceAll);
        }

        #[unsafe(method(closeBar:))]
        fn close_bar(&self, _: Option<&AnyObject>) {
            self.send(FindEvent::Close);
        }
    }
);

impl FindBar {
    /// Puts the box at the top right of `parent`, `top` points down.
    pub fn show(mtm: MainThreadMarker, parent: &NSView, top: f64, replaces: bool, on_event: impl Fn(FindEvent) + 'static) -> Retained<Self> {
        let state = State {
            query: OnceCell::new(),
            replacement: OnceCell::new(),
            count: OnceCell::new(),
            on_event: Box::new(on_event),
        };
        let area = parent.bounds().size;
        let size = NSSize::new(WIDTH.min(area.width - 24.0), ROW + if replaces { SECOND_ROW } else { 0.0 });
        // Clear of the scroll bar.
        let frame = NSRect::new(NSPoint::new(area.width - size.width - 18.0, area.height - top - size.height), size);
        let this = Self::alloc(mtm).set_ivars(state);
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin);

        let mut x = size.width - EDGE;
        for (symbol, name, action) in [
            (ns_string!("xmark"), ns_string!("Close (Escape)"), sel!(closeBar:)),
            (ns_string!("arrow.down"), ns_string!("Next Match (Return)"), sel!(goDown:)),
            (ns_string!("arrow.up"), ns_string!("Previous Match (Shift+Return)"), sel!(goUp:)),
        ] {
            x -= BUTTON;
            let button = icon_button(mtm, symbol, name, action);
            unsafe { button.setTarget(Some(&this)) };
            button.setFrame(NSRect::new(NSPoint::new(x, (ROW - BUTTON) / 2.0), NSSize::new(BUTTON, BUTTON)));
            this.addSubview(&button);
        }
        let count = NSTextField::labelWithString(ns_string!(""), mtm);
        count.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(13.0, 0.0)));
        count.setAlignment(NSTextAlignment::Center);
        count.setFrame(NSRect::new(NSPoint::new(x - COUNT, (ROW - 17.0) / 2.0), NSSize::new(COUNT, 17.0)));
        this.addSubview(&count);
        let _ = this.ivars().count.set(count);

        let query = this.input(ns_string!("Find"), 0);
        let _ = this.ivars().query.set(query);
        if replaces {
            let replacement = this.input(ns_string!("Replace"), 1);
            let _ = this.ivars().replacement.set(replacement);
            let mut x = this.input_box(1).max().x + EDGE;
            for (title, action) in [(ns_string!("Replace"), sel!(replaceOne:)), (ns_string!("Replace All"), sel!(replaceAll:))] {
                let button = unsafe { NSButton::buttonWithTitle_target_action(title, Some(&this), Some(action), mtm) };
                button.setBezelStyle(NSBezelStyle::AccessoryBarAction);
                button.sizeToFit();
                let width = button.frame().size.width;
                button.setFrame(NSRect::new(NSPoint::new(x, ROW - 4.0), NSSize::new(width, INPUT)));
                x += width + 4.0;
                this.addSubview(&button);
            }
        }
        this.restyle();
        parent.addSubview(&this);
        this
    }

    /// The outline around a text field, by the number of its row.
    fn input_box(&self, row: usize) -> NSRect {
        let width = self.bounds().size.width - 2.0 * EDGE - 3.0 * BUTTON - COUNT;
        let y = if row == 0 { (ROW - INPUT) / 2.0 } else { ROW - 4.0 };
        NSRect::new(NSPoint::new(EDGE, y), NSSize::new(width.max(40.0), INPUT))
    }

    fn input(&self, hint: &NSString, row: usize) -> Retained<NSTextField> {
        let field = NSTextField::textFieldWithString(ns_string!(""), self.mtm());
        field.setPlaceholderString(Some(hint));
        field.setFont(Some(&NSFont::systemFontOfSize(FONT_SIZE)));
        field.setBordered(false);
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        if let Some(cell) = field.cell() {
            // Long text scrolls sideways.
            cell.setScrollable(true);
            cell.setWraps(false);
        }
        let around = self.input_box(row);
        field.sizeToFit();
        let height = field.frame().size.height;
        field.setFrame(NSRect::new(
            NSPoint::new(around.origin.x + 6.0, around.origin.y + ((INPUT - height) / 2.0).round()),
            NSSize::new(around.size.width - 12.0, height),
        ));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        self.addSubview(&field);
        field
    }

    fn send(&self, event: FindEvent) {
        (self.ivars().on_event)(event);
    }

    fn event_for(&self, control: &NSControl, command: Sel, shift: bool) -> Option<FindEvent> {
        let replacement = self.ivars().replacement.get();
        let is_replacement = replacement.is_some_and(|r| std::ptr::eq(Retained::as_ptr(r).cast(), control));
        if command == sel!(insertNewline:) {
            return Some(if is_replacement { FindEvent::Replace } else { FindEvent::Step(if shift { -1 } else { 1 }) });
        }
        let events = [(sel!(moveUp:), FindEvent::Step(-1)), (sel!(moveDown:), FindEvent::Step(1)), (sel!(cancelOperation:), FindEvent::Close)];
        events.into_iter().find(|(c, _)| *c == command).map(|(_, event)| event)
    }

    fn query_field(&self) -> &NSTextField {
        self.ivars().query.get().expect("made in show")
    }

    pub fn query(&self) -> String {
        self.query_field().stringValue().to_string()
    }

    pub fn set_query(&self, query: &str) {
        self.query_field().setStringValue(&NSString::from_str(query));
    }

    pub fn replacement(&self) -> String {
        self.ivars().replacement.get().map_or(String::new(), |r| r.stringValue().to_string())
    }

    pub fn replaces(&self) -> bool {
        self.ivars().replacement.get().is_some()
    }

    /// Takes the keyboard, with the query selected, so typing starts a new one.
    pub fn focus(&self) {
        unsafe { self.query_field().selectText(None) };
    }

    pub fn has_focus(&self) -> bool {
        self.query_field().currentEditor().is_some() || self.ivars().replacement.get().is_some_and(|r| r.currentEditor().is_some())
    }

    pub fn set_count(&self, text: &str, is_bad: bool) {
        if let Some(count) = self.ivars().count.get() {
            count.setStringValue(&NSString::from_str(text));
            count.setTextColor(Some(&color(if is_bad { theme().error } else { theme().tab_inactive_text })));
        }
    }

    /// Takes the colors of the theme in use.
    pub fn restyle(&self) {
        let text = color(theme().text);
        for view in self.subviews() {
            if let Some(button) = view.downcast_ref::<NSButton>() {
                button.setContentTintColor(Some(&text));
            }
        }
        for field in [self.ivars().query.get(), self.ivars().replacement.get()].into_iter().flatten() {
            field.setTextColor(Some(&text));
        }
        self.setNeedsDisplay(true);
    }

    fn draw(&self) {
        let size = self.bounds().size;
        let fill = |r: NSRect, radius, c| {
            color(c).set();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius).fill();
        };
        let inner = |r: NSRect| {
            NSRect::new(NSPoint::new(r.origin.x + 1.0, r.origin.y + 1.0), NSSize::new(r.size.width - 2.0, r.size.height - 2.0))
        };
        fill(self.bounds(), 7.0, theme().panel_border);
        fill(inner(NSRect::new(NSPoint::new(0.0, 0.0), size)), 6.0, theme().panel_bg);
        for row in 0..=usize::from(self.replaces()) {
            fill(self.input_box(row), 4.0, theme().input_border);
            fill(inner(self.input_box(row)), 3.0, theme().input_bg);
        }
    }

    /// Types a query as if from the keyboard.
    #[cfg(feature = "drive")]
    pub fn type_query(&self, query: &str) {
        self.set_query(query);
        self.send(FindEvent::Changed);
    }

    #[cfg(feature = "drive")]
    pub fn type_replacement(&self, text: &str) {
        self.ivars().replacement.get().expect("the text can be changed").setStringValue(&NSString::from_str(text));
    }

    #[cfg(feature = "drive")]
    pub fn press(&self, command: Sel, shift: bool) {
        self.send(self.event_for(self.query_field(), command, shift).expect("a key with a meaning"));
    }

    #[cfg(feature = "drive")]
    fn buttons(&self) -> Vec<Retained<NSButton>> {
        let mut buttons: Vec<_> = self.subviews().iter().filter_map(|v| v.downcast::<NSButton>().ok()).collect();
        buttons.sort_by(|a, b| {
            let place = |b: &NSButton| (b.frame().origin.y, b.frame().origin.x);
            place(a).partial_cmp(&place(b)).expect("places are numbers")
        });
        buttons
    }

    /// Clicks the button whose name starts with `name`.
    #[cfg(feature = "drive")]
    pub fn click(&self, name: &str) {
        let of = |b: &NSButton| b.toolTip().unwrap_or_else(|| b.title()).to_string();
        let exact = self.buttons().into_iter().find(|b| of(b) == name);
        let button = exact.or_else(|| self.buttons().into_iter().find(|b| of(b).starts_with(name)));
        unsafe { button.expect("the bar has such a button").performClick(None) };
    }

    #[cfg(feature = "drive")]
    pub fn state(&self) -> serde_json::Value {
        let action = |b: &NSButton| match b.action() {
            Some(a) if a == sel!(goUp:) => "arrow.up".to_owned(),
            Some(a) if a == sel!(goDown:) => "arrow.down".to_owned(),
            Some(a) if a == sel!(closeBar:) => "xmark".to_owned(),
            _ => b.title().to_string(),
        };
        let frame = self.frame();
        let parent = unsafe { self.superview() }.map_or(0.0, |p| p.bounds().size.width);
        serde_json::json!({
            "query": self.query(),
            "is_label_cut": self.ivars().count.get().map(|c| c.intrinsicContentSize().width > c.frame().size.width),
            "label": self.ivars().count.get().map(|c| c.stringValue().to_string()),
            "buttons": self.buttons().iter().map(|b| action(b)).collect::<Vec<_>>(),
            "size": [frame.size.width, frame.size.height],
            "edges": [frame.origin.x, frame.origin.x + frame.size.width, parent],
        })
    }
}
