//! What is in the title bar: the name of the folder, the button for the sidebar right
//! after it, and how much memory the app takes.
//!
//! macOS does not tell where its own title ends, so the name is drawn here instead.

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSAttributedStringNSStringDrawing, NSButton, NSFont, NSLayoutAttribute, NSTextAlignment, NSTextField, NSTitlebarAccessoryViewController, NSView, NSWindow,
    NSWindowTitleVisibility,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, ns_string};
use peekabyte_core::theme::theme;

use crate::render::color;
use crate::sidebar::{icon_button, label};

const HEIGHT: f64 = 22.0;
/// Before the name, where macOS has its own.
const START: f64 = 1.0;
/// What a label needs besides its letters, or else it cuts them.
const PADDING: f64 = 4.0;
/// Between the name and the button, which has some space of its own.
const GAP: f64 = 2.0;
const BUTTON: f64 = 32.0;
const NUMBER: f64 = 64.0;
/// Around the number.
const MARGIN: f64 = 12.0;

define_class!(
    /// Holds the name and the button. Only the button can be clicked, so that the window
    /// can be moved by its name.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteTitle"]
    struct Holder;

    impl Holder {
        #[unsafe(method_id(hitTest:))]
        fn hit(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            hit.filter(|view| view.downcast_ref::<NSButton>().is_some())
        }
    }
);

pub struct TitleBar {
    holder: Retained<Holder>,
    name: Retained<NSTextField>,
    /// Shows and hides the sidebar.
    button: Retained<NSButton>,
    memory: Retained<NSTextField>,
}

impl TitleBar {
    pub fn new(mtm: MainThreadMarker, ns: &NSWindow) -> Self {
        ns.setTitlebarAppearsTransparent(true);
        ns.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        let holder: Retained<Holder> = unsafe { msg_send![Holder::alloc(mtm), initWithFrame: rect(0.0, 0.0, 200.0, HEIGHT)] };
        let name = label(mtm, "", NSFont::titleBarFontOfSize(0.0));
        let button = icon_button(mtm, ns_string!("sidebar.left"), ns_string!("Show or Hide Sidebar (\u{2318}B)"), sel!(toggleFileList:));
        add(&holder, &[&name, &button], ns, NSLayoutAttribute::Left);

        let memory = label(mtm, "", NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0));
        memory.setAlignment(NSTextAlignment::Right);
        memory.setToolTip(Some(ns_string!("Memory that Peekabyte takes now, as Activity Monitor shows it")));
        memory.setFrame(rect(0.0, 4.0, NUMBER, 14.0));
        let corner = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, NUMBER + MARGIN, HEIGHT));
        add(&corner, &[&memory], ns, NSLayoutAttribute::Right);
        Self { holder, name, button, memory }
    }

    pub fn set_name(&self, name: &str, ns: &NSWindow) {
        let name = NSString::from_str(name);
        // For the Window menu and Mission Control.
        ns.setTitle(&name);
        self.name.setStringValue(&name);
        self.fit(ns);
    }

    /// Puts the button right after the name, and shortens that if there is no room.
    pub fn fit(&self, ns: &NSWindow) {
        let start = self.holder.convertPoint_toView(NSPoint::new(START, 0.0), None).x;
        let room = ns.frame().size.width - start - GAP - BUTTON - NUMBER - 2.0 * MARGIN;
        let size = self.name.attributedStringValue().size();
        let width = (size.width + PADDING).ceil().min(room.max(0.0));
        // macOS makes the holder as high as the title bar.
        let height = self.holder.frame().size.height;
        self.name.setFrame(rect(START, ((height - size.height) / 2.0).floor(), width, size.height));
        self.button.setFrame(rect(START + width + GAP, ((height - HEIGHT) / 2.0).floor(), BUTTON, HEIGHT));
        self.holder.setFrameSize(NSSize::new(START + width + GAP + BUTTON, height));
    }

    /// Shows how much memory the app takes, or nothing.
    pub fn show_memory(&self, text: &str) {
        if self.memory.stringValue().to_string() != text {
            self.memory.setStringValue(&NSString::from_str(text));
        }
    }

    pub fn restyle(&self) {
        self.name.setTextColor(Some(&color(theme().tab_inactive_text)));
        self.button.setContentTintColor(Some(&color(theme().text)));
        self.memory.setTextColor(Some(&color(theme().tab_inactive_text)));
    }
}

/// Puts views into the title bar, in the middle whatever height that has.
fn add(holder: &NSView, views: &[&NSView], ns: &NSWindow, side: NSLayoutAttribute) {
    for view in views {
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxYMargin);
        holder.addSubview(view);
    }
    let controller = NSTitlebarAccessoryViewController::new(ns.mtm());
    controller.setLayoutAttribute(side);
    controller.setView(holder);
    ns.addTitlebarAccessoryViewController(&controller);
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

#[cfg(feature = "drive")]
impl TitleBar {
    pub fn click_button(&self) {
        // Where the mouse would find it.
        let middle = NSPoint::new(BUTTON / 2.0, HEIGHT / 2.0);
        let at = self.button.convertPoint_toView(middle, unsafe { self.holder.superview() }.as_deref());
        assert!(self.holder.hitTest(at).is_some_and(|v| std::ptr::eq(&*v, &**self.button as &NSView)), "the button can be clicked");
        unsafe { self.button.performClick(None) };
    }

    pub fn memory(&self) -> Option<String> {
        Some(self.memory.stringValue().to_string()).filter(|t| !t.is_empty())
    }

    pub fn state(&self) -> serde_json::Value {
        let edges = |view: &NSView| {
            let r = view.convertRect_toView(view.bounds(), None);
            (r.origin.x, r.max().x)
        };
        let is_cut = |label: &NSTextField| label.attributedStringValue().size().width + PADDING > label.frame().size.width;
        let level = |view: &NSView| {
            let r = view.convertRect_toView(view.bounds(), None);
            r.origin.y + r.size.height / 2.0
        };
        let level = [level(&self.name), level(&self.button), level(&self.memory)];
        let (name, button, memory) = (edges(&self.name), edges(&self.button), edges(&self.memory));
        serde_json::json!({
            "name": self.name.stringValue().to_string(), "name_left": name.0, "name_right": name.1, "is_cut": is_cut(&self.name),
            "level": level, "button_left": button.0, "button_right": button.1,
            "memory_left": memory.0, "memory_right": memory.1, "is_memory_cut": is_cut(&self.memory),
        })
    }
}
