//! The menu bar. Shortcuts live here, so every one of them is discoverable.

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

const COMMAND: NSEventModifierFlags = NSEventModifierFlags::Command;
const CONTROL: NSEventModifierFlags = NSEventModifierFlags::Control;
const OPTION: NSEventModifierFlags = NSEventModifierFlags::Option;
const SHIFT: NSEventModifierFlags = NSEventModifierFlags::Shift;

pub fn install(mtm: MainThreadMarker) {
    let bar = NSMenu::new(mtm);
    let menus = [
        ("Peekabyte", vec![
            item(mtm, "About Peekabyte", sel!(orderFrontStandardAboutPanel:), "", COMMAND),
            separator(mtm),
            item(mtm, "Hide Peekabyte", sel!(hide:), "h", COMMAND),
            item(mtm, "Hide Others", sel!(hideOtherApplications:), "h", COMMAND | OPTION),
            separator(mtm),
            item(mtm, "Quit Peekabyte", sel!(terminate:), "q", COMMAND),
        ]),
        ("File", vec![
            item(mtm, "Open\u{2026}", sel!(openFolder:), "o", COMMAND),
            item(mtm, "Go to File\u{2026}", sel!(quickOpen:), "p", COMMAND),
            separator(mtm),
            item(mtm, "Save", sel!(saveTab:), "s", COMMAND),
            separator(mtm),
            item(mtm, "Close Tab", sel!(closeTab:), "w", COMMAND),
            item(mtm, "Reopen Closed Tab", sel!(reopenTab:), "t", COMMAND | SHIFT),
        ]),
        ("Edit", vec![
            item(mtm, "Undo", sel!(undo:), "z", COMMAND),
            item(mtm, "Redo", sel!(redo:), "z", COMMAND | SHIFT),
            separator(mtm),
            item(mtm, "Cut", sel!(cut:), "x", COMMAND),
            item(mtm, "Copy", sel!(copy:), "c", COMMAND),
            item(mtm, "Copy with Source", sel!(copyWithSource:), "c", COMMAND | SHIFT),
            item(mtm, "Paste", sel!(paste:), "v", COMMAND),
            item(mtm, "Select All", sel!(selectAll:), "a", COMMAND),
            separator(mtm),
            item(mtm, "Find\u{2026}", sel!(findInFile:), "f", COMMAND),
            item(mtm, "Find Next", sel!(findNext:), "g", COMMAND),
            item(mtm, "Find Previous", sel!(findPrevious:), "g", COMMAND | SHIFT),
            item(mtm, "Replace\u{2026}", sel!(replaceInFile:), "f", COMMAND | OPTION),
            separator(mtm),
            item(mtm, "Search in All Files\u{2026}", sel!(findInFolder:), "f", COMMAND | SHIFT),
        ]),
        ("View", vec![
            item(mtm, "Edit or Preview Markdown", sel!(toggleRaw:), "v", COMMAND | SHIFT),
            separator(mtm),
            item(mtm, "Show or Hide Sidebar", sel!(toggleFileList:), "b", COMMAND),
            item(mtm, "Explorer", sel!(focusFileList:), "e", COMMAND | SHIFT),
            separator(mtm),
            // The arrow keys.
            item(mtm, "Next Change", sel!(nextChange:), "\u{f701}", COMMAND | OPTION),
            item(mtm, "Previous Change", sel!(previousChange:), "\u{f700}", COMMAND | OPTION),
            separator(mtm),
            item(mtm, "Zoom In", sel!(zoomIn:), "=", COMMAND),
            hidden(item(mtm, "Zoom In", sel!(zoomIn:), "+", COMMAND)),
            item(mtm, "Zoom Out", sel!(zoomOut:), "-", COMMAND),
            item(mtm, "Actual Size", sel!(zoomReset:), "0", COMMAND),
            separator(mtm),
            item(mtm, "Memory in Title Bar", sel!(toggleMemory:), "", COMMAND),
            submenu(mtm, "Theme", &[
                item(mtm, "Dark", sel!(useDarkTheme:), "", COMMAND),
                item(mtm, "Light", sel!(useLightTheme:), "", COMMAND),
                item(mtm, "Same as macOS", sel!(useSystemTheme:), "", COMMAND),
            ]),
        ]),
        ("Window", vec![
            item(mtm, "Minimize", sel!(performMiniaturize:), "m", COMMAND),
            item(mtm, "Zoom", sel!(performZoom:), "", COMMAND),
            item(mtm, "Full Screen", sel!(toggleFullScreen:), "f", COMMAND | CONTROL),
            separator(mtm),
            item(mtm, "Next Tab", sel!(nextTab:), "\t", CONTROL),
            item(mtm, "Previous Tab", sel!(previousTab:), "\t", CONTROL | SHIFT),
            hidden(item(mtm, "Next Tab", sel!(nextTab:), "]", COMMAND | SHIFT)),
            hidden(item(mtm, "Previous Tab", sel!(previousTab:), "[", COMMAND | SHIFT)),
        ]),
    ];
    for (title, items) in menus {
        bar.addItem(&submenu(mtm, title, &items));
    }
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));
}

fn submenu(mtm: MainThreadMarker, title: &str, items: &[Retained<NSMenuItem>]) -> Retained<NSMenuItem> {
    let title = NSString::from_str(title);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
    items.iter().for_each(|i| menu.addItem(i));
    let holder = NSMenuItem::new(mtm);
    holder.setTitle(&title);
    holder.setSubmenu(Some(&menu));
    holder
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    key: &str,
    modifiers: NSEventModifierFlags,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    };
    item.setKeyEquivalentModifierMask(modifiers);
    item
}

/// A second shortcut for an item that is already in the menu.
fn hidden(item: Retained<NSMenuItem>) -> Retained<NSMenuItem> {
    item.setHidden(true);
    item.setAllowsKeyEquivalentWhenHidden(true);
    item
}

fn separator(mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    NSMenuItem::separatorItem(mtm)
}
