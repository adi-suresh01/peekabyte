//! A short message in the lower right corner, gone after a few seconds.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use block2::RcBlock;
use mdview_core::theme::DARK_MODERN;
use objc2::rc::{Retained, Weak};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSBox, NSBoxType, NSButton, NSFont, NSLineBreakMode, NSTextField, NSTitlePosition, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSTimer, ns_string};

use crate::render::color;

const SECONDS: f64 = 6.0;
const MARGIN: f64 = 16.0;

#[derive(Default)]
pub struct Toast {
    shown: RefCell<Option<Shown>>,
}

struct Shown {
    panel: Retained<NSBox>,
    timer: Retained<NSTimer>,
    #[cfg(feature = "drive")]
    message: String,
    file: Option<PathBuf>,
}

impl Toast {
    /// Shows a message over `parent`. With a file, it offers to reveal that in Finder.
    pub fn show(&self, mtm: MainThreadMarker, parent: &NSView, message: &str, file: Option<&Path>) {
        self.hide();
        let label = NSTextField::labelWithString(&NSString::from_str(message), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        label.setTextColor(Some(&color(DARK_MODERN.text)));
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        label.sizeToFit();
        let button = file.map(|_| {
            // Without a target, the action goes to the app delegate.
            let title = ns_string!("Reveal in Finder");
            let button = unsafe { NSButton::buttonWithTitle_target_action(title, None, Some(sel!(revealFile:)), mtm) };
            button.sizeToFit();
            button
        });
        let button_width = button.as_ref().map_or(0.0, |b| b.frame().size.width + 12.0);
        let area = parent.bounds().size;
        let text_width = label.frame().size.width.min(area.width - 2.0 * MARGIN - 32.0 - button_width).max(0.0);
        let size = NSSize::new(text_width + button_width + 32.0, 44.0);
        let panel = NSBox::initWithFrame(
            NSBox::alloc(mtm),
            NSRect::new(NSPoint::new(area.width - size.width - MARGIN, MARGIN), size),
        );
        panel.setBoxType(NSBoxType::Custom);
        panel.setTitlePosition(NSTitlePosition::NoTitle);
        panel.setFillColor(&color(DARK_MODERN.sidebar_bg));
        panel.setBorderColor(&color(DARK_MODERN.border));
        panel.setCornerRadius(4.0);
        panel.setContentViewMargins(NSSize::new(0.0, 0.0));
        panel.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxYMargin);
        let height = label.frame().size.height;
        label.setFrame(NSRect::new(NSPoint::new(16.0, (size.height - height) / 2.0), NSSize::new(text_width, height)));
        panel.addSubview(&label);
        if let Some(button) = &button {
            let height = button.frame().size.height;
            button.setFrameOrigin(NSPoint::new(16.0 + text_width + 12.0, (size.height - height) / 2.0));
            panel.addSubview(button);
        }
        parent.addSubview(&panel);

        let gone = Weak::from_retained(&panel);
        let remove = RcBlock::new(move |_| {
            if let Some(panel) = gone.load() {
                panel.removeFromSuperview();
            }
        });
        let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(SECONDS, false, &remove) };
        *self.shown.borrow_mut() = Some(Shown {
            panel,
            timer,
            #[cfg(feature = "drive")]
            message: message.to_owned(),
            file: file.map(Path::to_owned),
        });
    }

    pub fn hide(&self) {
        if let Some(shown) = self.shown.borrow_mut().take() {
            shown.timer.invalidate();
            shown.panel.removeFromSuperview();
        }
    }

    /// The file the message is about.
    pub fn file(&self) -> Option<PathBuf> {
        self.shown.borrow().as_ref()?.file.clone()
    }

    #[cfg(feature = "drive")]
    pub fn message(&self) -> Option<String> {
        self.shown.borrow().as_ref().map(|s| s.message.clone())
    }
}
