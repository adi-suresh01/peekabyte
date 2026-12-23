//! The menu bar. Shortcuts live here, so every one of them is discoverable.

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

const COMMAND: NSEventModifierFlags = NSEventModifierFlags::Command;
const CONTROL: NSEventModifierFlags = NSEventModifierFlags::Control;
const SHIFT: NSEventModifierFlags = NSEventModifierFlags::Shift;

pub fn install(mtm: MainThreadMarker) {
    let bar = NSMenu::new(mtm);
    let menus = [
        ("Mdview", vec![
            item(mtm, "Hide Mdview", sel!(hide:), "h", COMMAND),
            separator(mtm),
            item(mtm, "Quit Mdview", sel!(terminate:), "q", COMMAND),
        ]),
        ("File", vec![
            item(mtm, "Close Tab", sel!(closeTab:), "w", COMMAND),
            item(mtm, "Reopen Closed Tab", sel!(reopenTab:), "t", COMMAND | SHIFT),
        ]),
        ("Edit", vec![
            item(mtm, "Copy", sel!(copy:), "c", COMMAND),
            item(mtm, "Select All", sel!(selectAll:), "a", COMMAND),
        ]),
        ("Window", vec![
            item(mtm, "Minimize", sel!(performMiniaturize:), "m", COMMAND),
            separator(mtm),
            item(mtm, "Next Tab", sel!(nextTab:), "\t", CONTROL),
            item(mtm, "Previous Tab", sel!(previousTab:), "\t", CONTROL | SHIFT),
            hidden(item(mtm, "Next Tab", sel!(nextTab:), "]", COMMAND | SHIFT)),
            hidden(item(mtm, "Previous Tab", sel!(previousTab:), "[", COMMAND | SHIFT)),
        ]),
    ];
    for (title, items) in menus {
        let title = NSString::from_str(title);
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
        items.iter().for_each(|i| menu.addItem(i));
        let holder = NSMenuItem::new(mtm);
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
    }
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));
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
