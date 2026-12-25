//! Test driver: runs commands from the file named by `PEEKABYTE_DRIVE`, one per
//! line, on the main thread. Only built with the `drive` feature.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Weak;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSButton, NSPasteboard, NSPasteboardTypeString, NSScreen, NSView,
};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGEvent, CGEventField, CGImageAlphaInfo, CGScrollEventUnit, kCGColorSpaceSRGB};
use objc2_quartz_core::CALayer;
use objc2_foundation::{NSArray, NSDictionary, NSPoint, NSRange, NSTimer};
use peekabyte_core::theme::{Appearance, PAPER_SELECTION, Rgba, theme};

use crate::AppDelegate;
use crate::image_view::ImageView;
use crate::pdf_view::PdfView;

pub struct Driver {
    commands: VecDeque<String>,
    resume_at: Option<Instant>,
    pause_until: Option<PathBuf>,
    clipboard: Option<String>,
    image: Option<Weak<ImageView>>,
    /// When the last search began, and how long finding took.
    searched: Option<Instant>,
    find_time: Duration,
    /// The most memory used while scrolling.
    most: u64,
    /// The most that the page had in pictures while flicked, in times of what is seen.
    pictures: f64,
    /// The least sharp that any part of the page was while flicked. 1 is all pixels.
    least_sharp: f64,
    /// How long each step through a PDF took, with everything on it.
    steps: Vec<Duration>,
    /// Where the color that was looked for is.
    color_at: Option<[usize; 4]>,
}

pub fn start(app: &AppDelegate) {
    let Some(script) = std::env::var_os("PEEKABYTE_DRIVE") else { return };
    let script = std::fs::read_to_string(&script).expect("PEEKABYTE_DRIVE names a readable file");
    let commands = script.lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect();
    *app.ivars().driver.borrow_mut() = Some(Driver { commands, resume_at: None, pause_until: None, clipboard: None, image: None, searched: None, find_time: Duration::ZERO, most: 0, pictures: 0.0, least_sharp: 1.0, steps: Vec::new(), color_at: None });
    ANSWERS.set(Some(VecDeque::new()));
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            0.01,
            app,
            sel!(driveTick:),
            None,
            true,
        );
    }
}

thread_local! {
    /// Answers for the questions to come. `None` while no script is running.
    static ANSWERS: RefCell<Option<VecDeque<String>>> = const { RefCell::new(None) };
    /// What will be picked the next time the app asks for a file or folder.
    static PICK: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// Stands in for the setting of macOS, so tests do not depend on it.
    static SYSTEM_IS_LIGHT: Cell<bool> = const { Cell::new(false) };
}

pub fn system_is_light() -> bool {
    SYSTEM_IS_LIGHT.get()
}

/// The path a script picked, or nothing as if it had cancelled. `None` while no
/// script is running.
pub fn picked() -> Option<Option<PathBuf>> {
    ANSWERS.with_borrow(Option::is_some).then(|| PICK.take())
}

/// The button a script chose. Without an answer, edits are given up, so that a
/// script can always end.
pub fn answer(buttons: &[&str]) -> Option<usize> {
    let answer = ANSWERS.with_borrow_mut(|a| a.as_mut().map(VecDeque::pop_front))?;
    let title = match answer.as_deref() {
        Some("save") => "Save",
        Some("overwrite") => "Overwrite",
        Some("reload") => "Reload from Disk",
        Some("cancel") => "Cancel",
        _ => "Don't Save",
    };
    Some(buttons.iter().position(|b| *b == title).unwrap_or(buttons.len() - 1))
}

static FLICKING: AtomicBool = AtomicBool::new(false);
/// Counts flicks. A new one ends the one before, as a finger on the trackpad does.
static FLICKS: AtomicU64 = AtomicU64::new(0);
static MOST: AtomicU64 = AtomicU64::new(0);

/// Sends what macOS sends for a flick on a trackpad: the finger, speeding up, and
/// then the page rolling on. Goes back up if `fastest` is below zero. Notes the most
/// memory used on the way.
fn flick(fastest: f64, window: i64, place: NSPoint, inside: NSPoint) {
    let number = FLICKS.fetch_add(1, Ordering::Relaxed) + 1;
    let is_last = || FLICKS.load(Ordering::Relaxed) == number;
    let send = |delta: f64, phase: i64, rolling: i64| {
        let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, delta as i32, 0, 0).expect("it can be made");
        let set = |field, value| CGEvent::set_integer_value_field(Some(&event), field, value);
        CGEvent::set_location(Some(&event), place);
        set(CGEventField::ScrollWheelEventIsContinuous, 1);
        set(CGEventField::ScrollWheelEventScrollPhase, phase);
        set(CGEventField::ScrollWheelEventMomentumPhase, rolling);
        // The window it is for, and where in it, from its top. Neither the function
        // nor the first field has a public name.
        unsafe extern "C" {
            fn CGEventSetWindowLocation(event: &CGEvent, place: NSPoint);
        }
        unsafe { CGEventSetWindowLocation(&event, inside) };
        for field in [CGEventField(51), CGEventField::MouseEventWindowUnderMousePointer, CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent] {
            set(field, window);
        }
        CGEvent::post_to_pid(std::process::id() as libc::pid_t, Some(&event));
        std::thread::sleep(Duration::from_micros(8333));
        MOST.fetch_max(crate::memory::footprint(), Ordering::Relaxed);
    };
    send(-2.0, 1, 0);
    (1..=12).for_each(|i| send(-fastest * f64::from(i) / 12.0, 2, 0));
    send(0.0, 4, 0);
    let mut speed = fastest;
    send(-speed, 0, 1);
    while speed.abs() > 1.0 && is_last() {
        speed *= 0.965;
        send(-speed, 0, 2);
    }
    send(0.0, 0, 3);
    if is_last() {
        FLICKING.store(false, Ordering::Relaxed);
    }
}

/// Runs at most one line, so the app draws between commands. Commands joined by
/// ` && ` run before the app gets to do anything else.
pub fn tick(app: &AppDelegate, timer: &NSTimer) {
    let line = {
        let mut slot = app.ivars().driver.borrow_mut();
        let Some(driver) = slot.as_mut() else { return };
        if driver.resume_at.is_some_and(|t| Instant::now() < t) {
            return;
        }
        if driver.pause_until.as_ref().is_some_and(|p| !p.exists()) {
            return;
        }
        driver.resume_at = None;
        driver.pause_until = None;
        match driver.commands.pop_front() {
            Some(line) => line,
            None => return timer.invalidate(),
        }
    };
    for line in line.split(" && ") {
        let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
        run(app, line, command, arg);
    }
}

fn run(app: &AppDelegate, line: &str, command: &str, arg: &str) {
    let window = app.front().expect("a window is open");
    // A path inside the folder on show.
    let place = |path: &str| {
        let folder = window.sidebar().folder().expect("a folder is on show");
        if path == "." { folder } else { folder.join(path) }
    };
    let set = |f: &dyn Fn(&mut Driver)| f(app.ivars().driver.borrow_mut().as_mut().expect("driver is running"));
    match command {
        "open" | "open-temp" => {
            window.open(Path::new(arg), command == "open-temp");
            let state = app.ivars();
            state.first_shown.get_or_init(|| state.started.elapsed());
        }
        "activate" => window.activate_path(Path::new(arg)),
        "close" => window.close_tab(),
        "reopen" => window.reopen_tab(),
        "scroll-to" => window.scroll_to(arg.parse().expect("scroll-to takes a source offset")),
        "scroll-y" => {
            window.md().set_scroll_y(arg.parse().expect("scroll-y takes points"));
            set(&|d| d.most = d.most.max(crate::memory::footprint()));
        }
        "flick" => {
            let view = window.md().view();
            let middle = NSPoint::new(view.bounds().size.width / 2.0, view.bounds().size.height / 2.0);
            let number = view.window().expect("it is in a window").windowNumber();
            let mut place = view.window().unwrap().convertPointToScreen(view.convertPoint_toView(middle, None));
            // Events count from the top of the first screen, and windows from its bottom.
            let screen = NSScreen::screens(app.mtm()).firstObject().expect("there is a screen").frame().size.height;
            place.y = screen - place.y;
            let frame = view.window().unwrap().frame();
            let inside = NSPoint::new(place.x - frame.origin.x, frame.origin.y + frame.size.height - (screen - place.y));
            let fastest = arg.parse().expect("flick takes points per event");
            FLICKING.store(true, Ordering::Relaxed);
            std::thread::spawn(move || flick(fastest, number as i64, place, inside));
        }
        "wait-flick" => {
            if FLICKING.load(Ordering::Relaxed) {
                set(&|d| d.commands.push_front(line.to_owned()));
            }
            let page = window.md().page();
            let seen = page.visibleRect().size;
            let scale = page.window().map_or(1.0, |w| w.backingScaleFactor());
            let pictures = page.layer().map_or(0.0, |l| crate::page::picture_pixels(&l)) / (seen.width * seen.height * scale * scale);
            set(&|d| {
                d.most = d.most.max(MOST.load(Ordering::Relaxed));
                d.pictures = d.pictures.max(pictures);
                d.least_sharp = d.least_sharp.min(page.sharpness());
            });
        }
        "click-link" => window.md().click_link(arg.parse().expect("click-link takes a number")),
        "copy-all" => {
            // A pasteboard of its own, so tests never touch the real clipboard.
            let page = window.md().page();
            unsafe { page.selectAll(None) };
            let board = NSPasteboard::pasteboardWithUniqueName();
            page.writeSelectionToPasteboard_types(&board, &NSArray::new());
            let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string());
            set(&|d| d.clipboard = text.clone());
        }
        "copy-source" => {
            let board = NSPasteboard::pasteboardWithUniqueName();
            window.copy_with_source(&board);
            let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string());
            set(&|d| d.clipboard = text.clone());
        }
        // From the first of two words on show to the end of the second.
        "select-words" => {
            let (from, to) = arg.split_once(" .. ").unwrap_or((arg, arg));
            window.select_words(from, to);
        }
        "find" => window.find(false),
        "find-replace" => window.find(true),
        "find-type" => {
            let started = Instant::now();
            set(&|d| d.searched = Some(started));
            window.find_bar().type_query(arg);
            set(&|d| d.find_time = started.elapsed());
        }
        "replace-with" => window.find_bar().type_replacement(arg),
        "find-next" => window.find_step(1),
        "find-click" => window.find_bar().click(arg),
        "find-key" => {
            let command = match arg {
                "up" => sel!(moveUp:),
                "down" => sel!(moveDown:),
                "escape" => sel!(cancelOperation:),
                _ => sel!(insertNewline:),
            };
            window.find_bar().press(command, arg == "shift-return");
        }
        "search-folder" => window.search_folder(),
        "search-type" => {
            set(&|d| d.searched = Some(Instant::now()));
            window.search_pane().type_query(arg);
        }
        "wait-search" => {
            if window.search_pane().is_searching() {
                set(&|d| d.commands.push_front(line.to_owned()));
            } else {
                set(&|d| d.find_time = d.searched.map_or(d.find_time, |t| t.elapsed()));
            }
        }
        "search-click" | "search-double-click" => {
            window.search_pane().click_row(arg.parse().expect("takes a row"), command == "search-click");
        }
        "search-key" => window.search_pane().press(match arg {
            "up" => sel!(moveUp:),
            "down" => sel!(moveDown:),
            "escape" => sel!(cancelOperation:),
            _ => sel!(insertNewline:),
        }),
        "click-search-button" => click_button(window.sidebar().view(), sel!(findInFolder:)),
        "click-explorer-button" => click_button(&window.search_pane(), sel!(focusFileList:)),
        "focus-content" => window.focus_content(),
        // Through the window, as from the keyboard.
        "press-escape" => window.press("\u{1b}", 53),
        "pdf-step" => {
            let started = Instant::now();
            window.with_pdf(|p| p.scroll_by(arg.parse().expect("takes points")));
            set(&|d| d.steps.push(started.elapsed()));
            set(&|d| d.most = d.most.max(crate::memory::footprint()));
        }
        // Under load, the window can take a while to appear.
        "wait-drawn" => {
            let mut is_drawn = false;
            window.with_pdf(|p| is_drawn = p.is_drawn());
            if !is_drawn {
                set(&|d| d.commands.push_front(line.to_owned()));
            }
        }
        "pdf-page" => window.with_pdf(|p| p.go_to_page(arg.parse().expect("takes the number of a page"))),
        "pdf-time" => window.with_pdf(PdfView::time_again),
        "pdf-scroll" => {
            window.with_pdf(|p| p.scroll_to(arg.parse().expect("takes a share")));
            set(&|d| d.most = d.most.max(crate::memory::footprint()));
        }
        // From one point of a page to another, with some stops between.
        "pdf-drag" => {
            let at: Vec<f32> = arg.split(' ').map(|n| n.parse().expect("takes numbers")).collect();
            let point = |i: usize| window.pdf_point(at[i] as usize, at[i + 1], at[i + 2]);
            let (from, to) = (point(0), point(3));
            window.mouse("down", from, 1, false);
            for step in 1..=4 {
                let share = f64::from(step) / 4.0;
                let on_the_way = |a: f64, b: f64| a + (b - a) * share;
                window.mouse("drag", NSPoint::new(on_the_way(from.x, to.x), on_the_way(from.y, to.y)), 1, false);
            }
            window.mouse("up", to, 1, false);
        }
        // Page, place, and how many clicks.
        "pdf-click" | "pdf-hover" => {
            let mut at = arg.split(' ').map_while(|n| n.parse::<f32>().ok());
            let mut next = || at.next().expect("takes a page and a place");
            let point = window.pdf_point(next() as usize, next(), next());
            if command == "pdf-hover" {
                return window.mouse("move", point, 0, false);
            }
            for click in 1..=next() as isize {
                window.mouse("down", point, click, arg.ends_with("shift"));
                window.mouse("up", point, click, arg.ends_with("shift"));
            }
        }
        "pdf-copy" => {
            // As with `copy-all`.
            let board = NSPasteboard::pasteboardWithUniqueName();
            window.with_pdf(|p| p.copy_to(&board));
            set(&|d| d.most = d.most.max(crate::memory::footprint()));
            let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string());
            set(&|d| d.clipboard = text.clone());
        }
        "press-select-all" => window.perform(sel!(selectAll:)),
        "wait-find" => {
            set(&|d| d.most = d.most.max(crate::memory::footprint()));
            if window.is_finding() {
                set(&|d| d.commands.push_front(line.to_owned()));
            } else {
                set(&|d| d.find_time = d.searched.map_or(d.find_time, |t| t.elapsed()));
            }
        }
        // Opens every PDF named in a list, and draws the start, middle and end.
        "pdf-all" => {
            let list = std::fs::read_to_string(arg).expect("the list is readable");
            let mut report = String::new();
            for path in list.lines() {
                std::fs::write(format!("{arg}.at"), path).expect("can be written");
                let started = Instant::now();
                let result = objc2::rc::autoreleasepool(|_| window.try_pdf(Path::new(path)));
                report += &format!("{result} {} {} {path}\n", started.elapsed().as_millis(), crate::memory::footprint() >> 20);
            }
            std::fs::write(format!("{arg}.done"), report).expect("can be written");
        }
        "press" => {
            let (letters, code) = match arg {
                "space" => (" ", 49),
                "down" => ("\u{f701}", 125),
                "up" => ("\u{f700}", 126),
                "end" => ("\u{f72b}", 119),
                _ => ("\u{f729}", 115),
            };
            window.press(letters, code);
        }
        "show-selection" => window.with_editor(|e| e.scrollRangeToVisible(e.selectedRange())),
        "select" => {
            let (at, len) = arg.split_once(' ').expect("takes a place and a length");
            let range = NSRange::new(at.parse().expect("a number"), len.parse().expect("a number"));
            window.with_editor(|e| e.setSelectedRange(range));
        }
        "folder" => window.set_folder(Path::new(arg)),
        "toggle" => window.toggle_raw(),
        "save" => window.save_active(),
        "answer" => ANSWERS.with_borrow_mut(|a| a.get_or_insert_default().push_back(arg.to_owned())),
        "cursor" => window.with_editor(|e| {
            e.setSelectedRange(NSRange::new(arg.parse().expect("cursor takes an offset"), 0));
        }),
        // One character at a time, as from a keyboard. `\\n` is Return.
        "type" => window.with_editor(|e| {
            for (i, line) in arg.split("\\n").enumerate() {
                if i > 0 {
                    let () = unsafe { msg_send![e, doCommandBySelector: sel!(insertNewline:)] };
                }
                line.chars().filter(|_| e.isEditable()).for_each(|c| e.insert(&c.to_string()));
            }
        }),
        "paste" => window.with_editor(|e| e.insert(&arg.replace("\\r", "\r").replace("\\n", "\n"))),
        "undo" => window.with_editor(|e| {
            let () = unsafe { msg_send![e, undo: None::<&AnyObject>] };
        }),
        "redo" => window.with_editor(|e| {
            let () = unsafe { msg_send![e, redo: None::<&AnyObject>] };
        }),
        "kill" => {
            let _ = std::process::Command::new("kill").args(["-9", &std::process::id().to_string()]).status();
        }
        "quick-open" => window.quick_open(),
        "quick-type" => window.quick_panel().expect("the box is open").answer(Some(arg)),
        "quick-escape" => window.quick_panel().expect("the box is open").answer(None),
        "wait-files" => {
            if !window.quick_panel().expect("the box is open").is_ready() {
                set(&|d| d.commands.push_front(line.to_owned()));
            }
        }
        // Lays out every file named in a list. The file being worked on is noted
        // next to the list, to know which one was to blame for a crash.
        "render-all" => {
            let list = std::fs::read_to_string(arg).expect("the list is readable");
            let mut slowest = (0, "");
            for path in list.lines() {
                std::fs::write(format!("{arg}.at"), path).expect("can be written");
                let started = Instant::now();
                objc2::rc::autoreleasepool(|_| window.render_only(Path::new(path)));
                slowest = slowest.max((started.elapsed().as_millis(), path));
            }
            let count = list.lines().count();
            std::fs::write(format!("{arg}.done"), format!("{count} files, slowest {} ms {}", slowest.0, slowest.1)).expect("can be written");
        }
        "open-path" => app.open_path(Path::new(arg)),
        "pick" => PICK.set(Some(PathBuf::from(arg))),
        "click-sidebar-button" => window.click_sidebar_button(),
        "click-plus" => window.sidebar().click_plus(),
        "close-window" => window.close_window(),
        // Tells later whether the image on show is still in memory.
        "watch-image" => {
            let image = window.shown_image().expect("an image is on show");
            set(&|d| d.image = Some(Weak::from_retained(&image)));
        }
        "sidebar" => window.toggle_sidebar(),
        "focus-sidebar" => window.focus_sidebar(),
        "click" => window.sidebar().click_path(&place(arg), true),
        "double-click" => window.sidebar().click_path(&place(arg), false),
        "expand" => assert!(window.sidebar().show_path(&place(arg), true), "{arg} is in the folder"),
        "start-name" => window.sidebar().start_name(&place(arg), false),
        "finish-name" => window.sidebar().finish_name(Some(arg)),
        "type-escape" | "type-escape-new" => {
            window.sidebar().start_name(&place(arg), command == "type-escape-new");
            window.sidebar().finish_name(None);
        }
        "type-name" | "type-new" => {
            let (path, name) = arg.split_once(' ').expect("takes a path and a name");
            window.sidebar().start_name(&place(path), command == "type-new");
            window.sidebar().finish_name(Some(name));
        }
        // Where a color is in the window, as left, bottom, right and top.
        "find-color" => {
            let [r, g, b] = [0, 2, 4].map(|i| u8::from_str_radix(&arg[i..i + 2], 16).expect("takes a color"));
            window.draw_now();
            let (width, pixels) = window.frame_view().and_then(|v| pixels(&v)).expect("the window has pixels");
            let at = edges_of(&pixels, width, Rgba::solid(r, g, b));
            set(&|d| d.color_at = at);
        }
        "wait-diagrams" => {
            if window.md().drawings().is_waiting() {
                set(&|d| d.commands.push_front(line.to_owned()));
            }
        }
        "count-memory" => app.count_memory(),
        "toggle-memory" => {
            let () = unsafe { msg_send![app, toggleMemory: None::<&AnyObject>] };
        }
        "wait-references" => {
            if window.is_checking_references() {
                set(&|d| d.commands.push_front(line.to_owned()));
            }
        }
        // As when one comes back from another app.
        "focus-window" => window.is_back(),
        "leave-window" => window.went_away(),
        "next-change" => window.step_change(1),
        "previous-change" => window.step_change(-1),
        // These act behind the app's back, as another program would.
        "write" | "move" | "copy-over" => {
            let (first, second) = arg.split_once(' ').expect("takes two arguments");
            match command {
                "write" => std::fs::write(first, second).expect("can be written"),
                "move" => std::fs::rename(first, second).expect("can be moved"),
                _ => std::fs::copy(first, second).map(|_| ()).expect("can be copied"),
            }
        }
        "delete" => std::fs::remove_file(arg).expect("can be deleted"),
        "trash" => window.sidebar().trash_path(&place(arg)),
        "rename" | "new-file" | "new-folder" => {
            let (path, name) = arg.split_once(' ').expect("takes a path and a name");
            match command {
                "rename" => window.sidebar().rename_path(&place(path), name),
                kind => window.sidebar().create(&place(path), name, kind == "new-folder"),
            }
        }
        "wait-images" => {
            // Images load when they are first drawn, so make sure that has happened.
            // Under load, the window can take a while to appear.
            window.draw_now();
            if !window.has_drawn() || !window.images().is_idle() {
                set(&|d| d.commands.push_front(line.to_owned()));
            }
        }
        "theme" => app.set_appearance(match arg {
            "light" => Appearance::Light,
            "system" => Appearance::System,
            _ => Appearance::Dark,
        }),
        "system" => {
            SYSTEM_IS_LIGHT.set(arg == "light");
            app.update_theme();
        }
        "zoom" => app.zoom(match arg {
            "in" => Some(1),
            "out" => Some(-1),
            _ => None,
        }),
        "resize" => {
            let (width, height) = arg.split_once(' ').expect("resize takes a width and a height");
            window.resize(width.parse().expect("a number"), height.parse().expect("a number"));
        }
        "wait" => {
            let ms = arg.parse().expect("wait takes milliseconds");
            set(&|d| d.resume_at = Some(Instant::now() + Duration::from_millis(ms)));
        }
        "pause" => set(&|d| d.pause_until = Some(PathBuf::from(arg))),
        "shot" => shot(&window.frame_view().expect("window has a frame"), Path::new(arg)),
        // What is really on screen, from the window server. An app may always see
        // its own windows.
        "true-shot" => window.true_shot(Path::new(arg)),
        "state" => {
            let mut state = window.state();
            state["clipboard_text"] = app.ivars().driver.borrow().as_ref().and_then(|d| d.clipboard.clone()).into();
            state["image_alive"] = app.ivars().driver.borrow().as_ref().and_then(|d| d.image.as_ref()).map(|i| i.load().is_some()).into();
            let (width, pixels) = window.frame_view().and_then(|v| pixels(&v)).unwrap_or_default();
            // A line across the middle of the window.
            let row = if width > 0 { &pixels[pixels.len() / width / 2 * width..][..width] } else { &[] };
            let mark = theme().find_match;
            state["find"]["marked"] = pixels.contains(&u32::from_le_bytes([mark.0, mark.1, mark.2, mark.3])).into();
            if state["pdf"].is_object() {
                state["pdf"]["color_on_screen"] = serde_json::json!(edges_of(&pixels, width, PAPER_SELECTION));
            }
            state["lines_across"] = (1..row.len()).filter(|x| row[*x] != row[x - 1]).collect();
            // Near the left and right edge, clear of the scroll bar.
            let hex = |x: usize| row.get(x).map(|p| p.to_le_bytes()).map(|[r, g, b, _]| format!("{r:02x}{g:02x}{b:02x}"));
            state["edge_colors"] = serde_json::json!([hex(4), hex(row.len().saturating_sub(22))]);
            state["windows"] = app.ivars().windows.borrow().iter().map(|w| {
                let w = w.state();
                let tabs = w["tabs"].as_array().map_or(&[][..], Vec::as_slice);
                let dirty = tabs.iter().any(|t| t["dirty"] == true);
                serde_json::json!({ "folder": w["folder"], "tabs": tabs.len(), "dirty": dirty })
            }).collect();
            state["news"] = window.md().news().into();
            // The height of each bar, as drawn.
            let x = window.md().bar_x() as usize;
            let bar = theme().changed;
            // Making the picture smaller changes thin lines a little.
            let is_bar = |p: u32| p.to_le_bytes().iter().zip([bar.0, bar.1, bar.2, bar.3]).all(|(a, b)| a.abs_diff(b) <= 20);
            let mut bars: Vec<usize> = vec![0];
            for p in pixels.iter().skip(x).step_by(width.max(1)).skip(crate::tabbar::HEIGHT as usize + 32) {
                match bars.last_mut() {
                    Some(height) if is_bar(*p) => *height += 1,
                    Some(0) => {}
                    _ => bars.push(0),
                }
            }
            state["bars"] = bars.into_iter().filter(|h| *h > 0).collect();
            state["news_on_screen"] = window.md().news_on_screen().into();
            state["dots"] = window.sidebar().dots().into();
            state["diagram_us"] = (crate::drawings::SLOWEST.get().as_micros() as u64).into();
            state["color_at"] = serde_json::json!(app.ivars().driver.borrow().as_ref().and_then(|d| d.color_at));
            state["pictures"] = app.ivars().driver.borrow().as_ref().map(|d| d.pictures).into();
            state["least_sharp"] = app.ivars().driver.borrow().as_ref().map(|d| d.least_sharp).into();
            state["sharpness"] = window.md().page().sharpness().into();
            state["scale"] = window.md().view().window().map(|w| w.backingScaleFactor()).into();
            state["may_flick"] = objc2_core_graphics::CGPreflightPostEventAccess().into();
            state["most_mb"] = app.ivars().driver.borrow().as_ref().map(|d| d.most >> 20).into();
            let mut steps = app.ivars().driver.borrow().as_ref().map_or_else(Vec::new, |d| d.steps.clone());
            steps.sort_unstable();
            state["step_us"] = [0.5, 0.95].map(|share| steps.get((steps.len() as f64 * share) as usize).map(|s| s.as_micros() as u64)).to_vec().into();
            state["find_ms"] = app.ivars().driver.borrow().as_ref().map(|d| d.find_time.as_millis() as u64).into();
            state["launch_ms"] = app.ivars().first_shown.get().map(|t| t.as_millis() as u64).into();
            // Written under another name first, so a waiting script never reads half a file.
            let partial = format!("{arg}.partial");
            std::fs::write(&partial, state.to_string()).expect("state path is writable");
            std::fs::rename(&partial, arg).expect("state path is writable");
        }
        "quit" => NSApplication::sharedApplication(app.mtm()).terminate(None),
        other => panic!("unknown driver command: {other}"),
    }
}

/// Left, bottom, right and top of where a color lies over white, counted from the
/// bottom left.
fn edges_of(pixels: &[u32], width: usize, wanted: Rgba) -> Option<[usize; 4]> {
    let is_close = |p: u32| {
        let part = |own: u8, i: usize| {
            // Over white paper.
            let mixed = (u32::from(own) * u32::from(wanted.3) + 255 * (255 - u32::from(wanted.3))) / 255;
            mixed.abs_diff(u32::from(p.to_le_bytes()[i])) <= 2
        };
        part(wanted.0, 0) && part(wanted.1, 1) && part(wanted.2, 2)
    };
    let height = pixels.len() / width.max(1);
    let places = pixels.iter().enumerate().filter(|(_, p)| is_close(**p)).map(|(i, _)| (i % width, height - i / width));
    places.fold(None, |edges: Option<[usize; 4]>, (x, y)| {
        let [left, low, right, high] = edges.unwrap_or([x, y - 1, x + 1, y]);
        Some([left.min(x), low.min(y - 1), right.max(x + 1), high.max(y)])
    })
}

fn click_button(view: &NSView, action: Sel) {
    let buttons: Vec<_> = view.subviews().iter().filter_map(|v| v.downcast::<NSButton>().ok()).collect();
    let button = buttons.iter().find(|b| b.action() == Some(action)).expect("there is such a button");
    unsafe { button.performClick(None) };
}

/// The window draws itself, so no screen recording permission is needed.
fn shot(view: &NSView, path: &Path) {
    let bounds = view.bounds();
    let rep = view.bitmapImageRepForCachingDisplayInRect(bounds).expect("view has a size");
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) };
    std::fs::write(path, png.expect("bitmap encodes as PNG").to_vec()).expect("shot path is writable");
}

/// Draws the layers that are above their neighbors on screen, which
/// `renderInContext` does not take into account.
fn draw_raised(top: &CALayer, layer: &CALayer, context: &CGContext) {
    let inner = unsafe { layer.sublayers() };
    for layer in inner.iter().flat_map(|l| l.iter()).filter(|l| !l.isHidden()) {
        if layer.zPosition() > 0.0 {
            let place = layer.convertRect_toLayer(layer.bounds(), Some(top)).origin;
            CGContext::save_g_state(Some(context));
            CGContext::translate_ctm(Some(context), place.x, place.y);
            layer.renderInContext(context);
            CGContext::restore_g_state(Some(context));
        } else {
            draw_raised(top, &layer, context);
        }
    }
}

/// Width of the window and its pixels, row by row. Reads the layers as they are
/// on screen, so it also finds what should be gone.
fn pixels(view: &NSView) -> Option<(usize, Vec<u32>)> {
    let size = view.bounds().size;
    let (width, height) = (size.width as usize, size.height as usize);
    let mut pixels = vec![0_u32; width * height];
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageAlphaInfo::PremultipliedLast.0;
    let context = unsafe { CGBitmapContextCreate(pixels.as_mut_ptr().cast(), width, height, 8, width * 4, Some(&space), info) }?;
    let top = view.layer()?;
    top.renderInContext(&context);
    draw_raised(&top, &top, &context);
    drop(context);
    Some((width, pixels))
}
