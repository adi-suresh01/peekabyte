//! Edits text as it is in the file. The text itself and its undo history live
//! in a `TextBuffer`; this view only shows it and reports what is typed.

use std::cell::{Cell, OnceCell, RefCell};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBaselineOffsetAttributeName, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSScrollView, NSSelectionAffinity,
    NSTextContainer, NSTextInputTraitType, NSTextStorage, NSTextStorageDelegate, NSTextStorageEditActions,
    NSTextView, NSView, NSViewBoundsDidChangeNotification,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSObject,
    NSObjectNSDelayedPerforming, NSPoint, NSRange, NSRect, NSSize, NSString, NSTimer, NSValue,
};
use peekabyte_core::files::Eol;
use peekabyte_core::highlight::{TokenKind, highlight};
use peekabyte_core::text::{Edit, byte_offset, indent_unit, utf16_len};
use peekabyte_core::theme::theme;

use crate::gutter::Gutter;
use crate::layout::TextLayout;
use crate::page::{scroll_to_char, top_char};
use crate::render::{color, token_color};

const FONT_SIZE: f64 = 12.0;
const LINE_HEIGHT: f64 = 18.0;
/// Longer texts are not colored.
const MAX_COLORED: usize = 1 << 20;
/// Longer texts are laid out while scrolling, because all at once takes too long.
const MAX_LAID_OUT: usize = 256 << 10;

/// How to show a text.
pub struct Setup {
    pub eol: Eol,
    pub lang: Option<&'static str>,
    pub zoom: f64,
    pub editable: bool,
    /// Whether long lines continue on the next line, as VS Code does for prose.
    pub wraps: bool,
}

/// A change made in the view, in UTF-16 units.
pub struct Typed {
    pub at: usize,
    pub removed: usize,
    pub inserted: String,
    /// Part of a character an input method is still working on.
    pub composing: bool,
}

pub enum EditorEvent {
    Typed(Typed),
    Undo,
    Redo,
}

pub struct State {
    setup: Setup,
    attributes: OnceCell<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>>,
    on_event: OnceCell<Box<dyn Fn(EditorEvent)>>,
    /// Set while the app itself changes the text.
    is_loading: Cell<bool>,
    is_composing: Cell<bool>,
    /// Set while text is put in that must stay exactly as it is.
    is_exact: Cell<bool>,
    indent: Cell<&'static str>,
    /// Start, length and kind of each colored piece, in UTF-16 units.
    tokens: RefCell<Vec<(u32, u32, TokenKind)>>,
    color_timer: RefCell<Option<Retained<NSTimer>>>,
    gutter: OnceCell<Retained<Gutter>>,
}

define_class!(
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteEditor"]
    #[ivars = State]
    pub struct EditorView;

    unsafe impl NSObjectProtocol for EditorView {}

    unsafe impl NSTextStorageDelegate for EditorView {
        #[unsafe(method(textStorage:didProcessEditing:range:changeInLength:))]
        fn changed(&self, storage: &NSTextStorage, what: NSTextStorageEditActions, range: NSRange, delta: isize) {
            let state = self.ivars();
            if !what.contains(NSTextStorageEditActions::EditedCharacters) {
                return;
            }
            let (at, removed) = (range.location, range.length.saturating_add_signed(-delta));
            let inserted = storage.string().substringWithRange(range).to_string();
            if state.gutter.get().is_some_and(|g| g.change(at, removed, &inserted)) {
                // The text can't be laid out again while it is changing.
                self.place_soon();
            }
            if !state.is_loading.get() {
                self.send(EditorEvent::Typed(Typed { at, removed, inserted, composing: state.is_composing.get() }));
                self.color_soon();
            }
        }
    }

    impl EditorView {
        /// Gives new lines the ending the file already uses, whether they are
        /// typed, pasted or dropped.
        #[unsafe(method(shouldChangeTextInRange:replacementString:))]
        fn should_change(&self, range: NSRange, text: Option<&NSString>) -> bool {
            let allowed: bool = unsafe { msg_send![super(self), shouldChangeTextInRange: range, replacementString: text] };
            let text = text.filter(|_| allowed && !self.ivars().is_loading.get() && !self.ivars().is_exact.get()).map(|t| t.to_string());
            let fitting = text.as_ref().map(|t| with_eol(t, self.ivars().setup.eol)).filter(|f| Some(f) != text.as_ref());
            if let Some(fitting) = &fitting {
                let () = unsafe { msg_send![self, insertText: &*NSString::from_str(fitting), replacementRange: range] };
            }
            allowed && fitting.is_none()
        }

        #[unsafe(method(insertNewline:))]
        fn new_line(&self, _: Option<&AnyObject>) {
            // The next line starts as far in as this one.
            let text = self.string();
            let caret = self.selectedRange().location;
            let line = text.lineRangeForRange(NSRange::new(caret, 0));
            let before = text.substringWithRange(NSRange::new(line.location, caret - line.location)).to_string();
            let indent: String = before.chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
            self.insert(&format!("\n{indent}"));
        }

        /// Escape.
        #[unsafe(method(cancelOperation:))]
        fn cancel(&self, _: Option<&AnyObject>) {
            let app = NSApplication::sharedApplication(self.mtm());
            unsafe { app.sendAction_to_from(sel!(putFindAway:), None, Some(self)) };
        }

        #[unsafe(method(insertTab:))]
        fn tab(&self, _: Option<&AnyObject>) {
            self.insert(self.ivars().indent.get());
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn compose(&self, text: &AnyObject, selected: NSRange, replaced: NSRange) {
            self.ivars().is_composing.set(true);
            unsafe { msg_send![super(self), setMarkedText: text, selectedRange: selected, replacementRange: replaced] }
        }

        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, text: &AnyObject, range: NSRange) {
            let () = unsafe { msg_send![super(self), insertText: text, replacementRange: range] };
            self.ivars().is_composing.set(false);
        }

        #[unsafe(method(unmarkText))]
        fn stop_composing(&self) {
            let () = unsafe { msg_send![super(self), unmarkText] };
            self.ivars().is_composing.set(false);
        }

        #[unsafe(method(undo:))]
        fn undo(&self, _: Option<&AnyObject>) {
            self.send(EditorEvent::Undo);
        }

        #[unsafe(method(redo:))]
        fn redo(&self, _: Option<&AnyObject>) {
            self.send(EditorEvent::Redo);
        }

        #[unsafe(method(validateUserInterfaceItem:))]
        fn validate(&self, item: &AnyObject) -> bool {
            let action: Option<Sel> = unsafe { msg_send![item, action] };
            // The view does not know that undo works, because it is ours.
            let is_undo = action.is_some_and(|a| a == sel!(undo:) || a == sel!(redo:));
            let usual: bool = unsafe { msg_send![super(self), validateUserInterfaceItem: item] };
            if is_undo { self.isEditable() } else { usual }
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.color_soon();
            self.number_lines();
        }

        #[unsafe(method(setSelectedRanges:affinity:stillSelecting:))]
        fn select(&self, ranges: &NSArray<NSValue>, affinity: NSSelectionAffinity, still: bool) {
            let () = unsafe { msg_send![super(self), setSelectedRanges: ranges, affinity: affinity, stillSelecting: still] };
            self.number_lines();
        }

        /// Otherwise macOS scrolls the text ahead of its line numbers.
        #[unsafe(method(isCompatibleWithResponsiveScrolling))]
        fn scrolls_ahead() -> bool {
            false
        }

        /// Colors and numbers what comes into view.
        #[unsafe(method(scrolled:))]
        fn scrolled(&self, _: &NSNotification) {
            self.color_visible();
            self.number_lines();
        }

        #[unsafe(method(placeParts))]
        fn place_parts(&self) {
            self.place();
        }
    }
);

impl EditorView {
    fn send(&self, event: EditorEvent) {
        if let Some(handler) = self.ivars().on_event.get() {
            handler(event);
        }
    }

    fn number_lines(&self) {
        if let Some(gutter) = self.ivars().gutter.get() {
            gutter.setNeedsDisplay(true);
        }
    }

    fn place_soon(&self) {
        unsafe { self.performSelector_withObject_afterDelay(sel!(placeParts), None, 0.0) };
    }

    /// Gives the line numbers the width they need, and the text the rest.
    fn place(&self) {
        let Some(gutter) = self.ivars().gutter.get() else { return };
        let (Some(scroll), Some(all)) = (self.enclosingScrollView(), unsafe { gutter.superview() }) else { return };
        let (size, width) = (all.bounds().size, gutter.width());
        gutter.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, size.height)));
        scroll.setFrame(NSRect::new(NSPoint::new(width, 0.0), NSSize::new((size.width - width).max(0.0), size.height)));
    }

    #[cfg(feature = "drive")]
    pub fn line_state(&self) -> serde_json::Value {
        self.ivars().gutter.get().expect("made with the text").state()
    }

    /// Inserts text as if it was typed.
    pub fn insert(&self, text: &str) {
        // An unset range means the selection.
        let selection = NSRange::new(objc2_foundation::NSNotFound as usize, 0);
        let () = unsafe { msg_send![self, insertText: &*NSString::from_str(text), replacementRange: selection] };
    }

    /// Replaces a part of the text, which is one step to undo.
    pub fn replace(&self, range: NSRange, text: &str) {
        self.ivars().is_exact.set(true);
        let () = unsafe { msg_send![self, insertText: &*NSString::from_str(text), replacementRange: range] };
        self.ivars().is_exact.set(false);
    }

    /// Finds the colors again once typing pauses.
    fn color_soon(&self) {
        let state = self.ivars();
        if state.setup.lang.is_none() {
            return;
        }
        if let Some(timer) = state.color_timer.borrow_mut().take() {
            timer.invalidate();
        }
        let view = Weak::from(self);
        let color = RcBlock::new(move |_| {
            if let Some(view) = view.load() {
                view.find_colors();
                view.color_visible();
            }
        });
        let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.15, false, &color) };
        *state.color_timer.borrow_mut() = Some(timer);
    }

    fn find_colors(&self) {
        let Some(lang) = self.ivars().setup.lang else { return };
        let mut tokens = self.ivars().tokens.borrow_mut();
        tokens.clear();
        if self.string().length() > MAX_COLORED {
            return;
        }
        let text = self.string().to_string();
        let (mut byte, mut unit) = (0, 0);
        for token in highlight(lang, &text) {
            unit += utf16_len(&text[byte..token.range.start]);
            let len = utf16_len(&text[token.range.clone()]);
            tokens.push((unit as u32, len as u32, token.kind));
            unit += len;
            byte = token.range.end;
        }
    }

    /// Colors only what is on screen. These colors are not part of the text, so
    /// they cost no layout and little memory.
    fn color_visible(&self) {
        let tokens = self.ivars().tokens.borrow();
        let (Some(layout), Some(container)) = (unsafe { self.layoutManager() }, unsafe { self.textContainer() }) else { return };
        let visible = self.visibleRect();
        // Some more on both sides, so that slow scrolling needs no work.
        let height = visible.size.height;
        let area = NSRect::new(
            NSPoint::new(visible.origin.x, visible.origin.y - height / 2.0),
            NSSize::new(visible.size.width, 2.0 * height),
        );
        let glyphs = layout.glyphRangeForBoundingRect_inTextContainer(area, &container);
        let chars = unsafe { layout.characterRangeForGlyphRange_actualGlyphRange(glyphs, std::ptr::null_mut()) };
        let end = chars.location + chars.length;
        let name = unsafe { NSForegroundColorAttributeName };
        layout.removeTemporaryAttribute_forCharacterRange(name, chars);
        let first = tokens.partition_point(|t| ((t.0 + t.1) as usize) <= chars.location);
        for (start, len, kind) in tokens[first..].iter().take_while(|t| (t.0 as usize) < end) {
            let range = NSRange::new(*start as usize, *len as usize);
            if range.location + range.length <= self.string().length() {
                unsafe { layout.addTemporaryAttribute_value_forCharacterRange(name, &color(token_color(*kind)), range) };
            }
        }
    }
}

pub struct Editor {
    /// Holds the line numbers and the text.
    all: Retained<NSView>,
    view: Retained<EditorView>,
    /// The text view does not keep its storage alive when built this way.
    storage: Retained<NSTextStorage>,
    layout: Retained<TextLayout>,
}

impl Editor {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, text: &str, setup: Setup, on_event: impl Fn(EditorEvent) + 'static) -> Self {
        let zoom = setup.zoom;
        let storage = NSTextStorage::new();
        let layout = TextLayout::create();
        // Lines have one height, so guessing the height of a long text works.
        layout.setAllowsNonContiguousLayout(text.len() > MAX_LAID_OUT);
        storage.addLayoutManager(&layout);
        let container = NSTextContainer::initWithSize(NSTextContainer::alloc(), NSSize::new(frame.size.width, f64::MAX));
        container.setWidthTracksTextView(setup.wraps);
        if !setup.wraps {
            container.setSize(NSSize::new(f64::MAX, f64::MAX));
        }
        layout.addTextContainer(&container);

        let state = State {
            attributes: OnceCell::new(),
            on_event: OnceCell::new(),
            is_loading: Cell::new(true),
            is_composing: Cell::default(),
            is_exact: Cell::default(),
            indent: Cell::new(indent_unit(text)),
            tokens: RefCell::default(),
            color_timer: RefCell::default(),
            gutter: OnceCell::new(),
            setup,
        };
        let view = EditorView::alloc(mtm).set_ivars(state);
        let view: Retained<EditorView> = unsafe { msg_send![super(view), initWithFrame: frame, textContainer: &*container] };
        let _ = view.ivars().on_event.set(Box::new(on_event));
        let setup = &view.ivars().setup;
        view.setEditable(setup.editable);
        view.setRichText(false);
        view.setImportsGraphics(false);
        view.setAllowsUndo(false);
        // Everything that would change what is typed.
        view.setAutomaticQuoteSubstitutionEnabled(false);
        view.setAutomaticDashSubstitutionEnabled(false);
        view.setAutomaticTextReplacementEnabled(false);
        view.setAutomaticSpellingCorrectionEnabled(false);
        view.setAutomaticTextCompletionEnabled(false);
        view.setAutomaticLinkDetectionEnabled(false);
        view.setAutomaticDataDetectionEnabled(false);
        view.setSmartInsertDeleteEnabled(false);
        view.setContinuousSpellCheckingEnabled(false);
        view.setGrammarCheckingEnabled(false);
        view.setInlinePredictionType(NSTextInputTraitType::No);
        view.setBackgroundColor(&color(theme().content_bg));
        view.setInsertionPointColor(Some(&color(theme().text)));
        view.setTextContainerInset(NSSize::new(8.0, 8.0));
        view.setVerticallyResizable(true);
        view.setHorizontallyResizable(!setup.wraps);
        view.setMinSize(NSSize::new(0.0, frame.size.height));
        view.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        let attributes = text_attributes(zoom);
        unsafe { view.setTypingAttributes(&attributes) };
        let content = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(text), &attributes) };
        storage.setAttributedString(&content);
        storage.setDelegate(Some(ProtocolObject::from_ref(&*view)));
        let gutter = Gutter::new(mtm, text, &attributes);
        gutter.follow(&view);
        let _ = view.ivars().attributes.set(attributes);
        view.setSelectedRange(NSRange::new(0, 0));

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setHasVerticalScroller(true);
        scroll.setHasHorizontalScroller(!view.ivars().setup.wraps);
        // One that comes and goes would change where lines wrap.
        scroll.setAutohidesScrollers(!view.ivars().setup.wraps);
        scroll.setBackgroundColor(&color(theme().content_bg));
        scroll.setDocumentView(Some(&view));
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &view,
                sel!(scrolled:),
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
        let all = NSView::initWithFrame(NSView::alloc(mtm), frame);
        gutter.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        all.addSubview(&gutter);
        all.addSubview(&scroll);
        let _ = view.ivars().gutter.set(gutter);
        view.place();
        if text.len() <= MAX_LAID_OUT {
            layout.ensureLayoutForTextContainer(&container);
        }
        view.sizeToFit();
        view.ivars().is_loading.set(false);
        view.find_colors();
        view.color_visible();
        Self { all, view, storage, layout }
    }

    pub fn view(&self) -> &NSView {
        &self.all
    }

    pub fn layout(&self) -> &TextLayout {
        &self.layout
    }

    /// The view that takes the keyboard.
    pub fn text_view(&self) -> &EditorView {
        &self.view
    }

    /// Changes the text to follow an undo or redo, and puts the cursor there.
    pub fn apply(&self, edit: &Edit) {
        let state = self.view.ivars();
        state.is_loading.set(true);
        let range = NSRange::new(edit.at, utf16_len(&edit.removed));
        let text = NSString::from_str(&edit.inserted);
        if let Some(attributes) = state.attributes.get() {
            let text = unsafe { NSAttributedString::new_with_attributes(&text, attributes) };
            self.storage.replaceCharactersInRange_withAttributedString(range, &text);
        }
        state.is_loading.set(false);
        let end = NSRange::new(edit.at + text.length(), 0);
        self.view.setSelectedRange(end);
        self.view.scrollRangeToVisible(end);
        self.view.color_soon();
    }

    /// Byte offset of the text at the top of the view.
    pub fn anchor(&self) -> usize {
        top_char(&self.view).map_or(0, |char| byte_offset(&self.text(), char, false))
    }

    pub fn scroll_to_anchor(&self, anchor: usize) {
        if anchor == 0 {
            return;
        }
        scroll_to_char(&self.view, self.char_at(anchor));
        self.view.color_visible();
    }

    /// Where a place in bytes is, in UTF-16 units.
    pub fn char_at(&self, place: usize) -> usize {
        let text = self.text();
        let mut end = place.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        utf16_len(&text[..end])
    }

    pub fn text(&self) -> String {
        self.storage.string().to_string()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        if let Some(timer) = self.view.ivars().color_timer.borrow_mut().take() {
            timer.invalidate();
        }
        self.storage.setDelegate(None);
        unsafe { NSObject::cancelPreviousPerformRequestsWithTarget(&self.view) };
    }
}

/// `text` with every line ending written the same way.
fn with_eol(text: &str, eol: Eol) -> String {
    let plain = text.replace("\r\n", "\n");
    match eol {
        Eol::Lf => plain,
        Eol::CrLf => plain.replace('\n', "\r\n"),
    }
}

fn text_attributes(zoom: f64) -> Retained<NSDictionary<NSAttributedStringKey, AnyObject>> {
    let size = FONT_SIZE * zoom;
    let font = NSFont::fontWithName_size(&NSString::from_str("Menlo-Regular"), size)
        .unwrap_or_else(|| NSFont::monospacedSystemFontOfSize_weight(size, 0.0));
    let height = LINE_HEIGHT * zoom;
    let lift = (height - (font.ascender() - font.descender() + font.leading())) / 2.0;
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setMinimumLineHeight(height);
    paragraph.setMaximumLineHeight(height);
    // As wide as four spaces.
    paragraph.setTabStops(Some(&NSArray::new()));
    paragraph.setDefaultTabInterval(4.0 * font.maximumAdvancement().width);
    let keys = unsafe {
        [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName, NSBaselineOffsetAttributeName]
    };
    let values: [Retained<AnyObject>; 4] = [
        font.into_super().into_super(),
        color(theme().text).into_super().into_super(),
        paragraph.into_super().into_super().into_super(),
        NSNumber::new_f64(lift.max(0.0)).into_super().into_super().into_super(),
    ];
    NSDictionary::from_retained_objects(&keys, &values)
}
