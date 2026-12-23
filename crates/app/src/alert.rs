//! Questions that need an answer before anything else can happen.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
use objc2_foundation::NSString;

/// Shows a question and returns the number of the button that was chosen.
pub fn ask(mtm: MainThreadMarker, question: &str, details: &str, buttons: &[&str]) -> usize {
    // Test runs give their answers in advance.
    #[cfg(feature = "drive")]
    if let Some(chosen) = crate::drive::answer(buttons) {
        return chosen;
    }
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(question));
    alert.setInformativeText(&NSString::from_str(details));
    for title in buttons {
        alert.addButtonWithTitle(&NSString::from_str(title));
    }
    usize::try_from(alert.runModal() - NSAlertFirstButtonReturn).unwrap_or(buttons.len())
}
