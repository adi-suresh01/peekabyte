//! The explorer: a folder and its files, read one level at a time.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSCellImagePosition, NSColor, NSControl, NSControlTextEditingDelegate, NSEvent, NSFont, NSFontWeightRegular, NSFontWeightSemibold,
    NSImage, NSImageSymbolConfiguration, NSImageView, NSLineBreakMode, NSMenu, NSMenuDelegate, NSMenuItem, NSOutlineView, NSOutlineViewDataSource,
    NSOutlineViewDelegate, NSPasteboard, NSPasteboardTypeString, NSRectFill, NSScrollView, NSSplitView,
    NSSplitViewDelegate, NSTableCellView, NSTableColumn, NSTableRowView, NSTableViewColumnAutoresizingStyle,
    NSTableViewStyle, NSTextField, NSTextFieldDelegate, NSTextView, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSIndexSet, NSNotification, NSPoint, NSRange, NSRect, NSSize, NSString, ns_string};
use peekabyte_core::kind::{FileKind, classify};
use peekabyte_core::theme::theme;
use peekabyte_core::tree::{Entry, new_name_error, read_dir, rename};

use crate::decode::file_url;
use crate::files::trash;
use crate::render::color;
use crate::seen;

pub const WIDTH: f64 = 260.0;
const MIN_WIDTH: f64 = 170.0;
const HEADER: f64 = 57.0;
const ROW: f64 = 22.0;

pub enum SidebarEvent {
    Open { path: PathBuf, temporary: bool },
    Moved { from: PathBuf, to: PathBuf },
    Trashed(PathBuf),
    Failed(String),
    /// Folders were opened or closed.
    Listed,
}

type Handler = Box<dyn Fn(SidebarEvent)>;

pub struct NodeState {
    path: PathBuf,
    name: String,
    kind: NodeKind,
    /// Read when the folder is opened, dropped when it is closed.
    children: RefCell<Option<Vec<Retained<Node>>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum NodeKind {
    Folder,
    File,
    /// Text in place of files that can't be read.
    Message,
    /// A row for typing the name of something new.
    NewFile,
    NewFolder,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PeekabyteNode"]
    #[ivars = NodeState]
    pub struct Node;
);

impl Node {
    fn new(path: PathBuf, name: String, kind: NodeKind) -> Retained<Self> {
        let state = NodeState { path, name, kind, children: RefCell::default() };
        let this = Self::alloc().set_ivars(state);
        unsafe { msg_send![super(this), init] }
    }

    fn is_dir(&self) -> bool {
        self.ivars().kind == NodeKind::Folder
    }

    /// Reads the folder again. Rows that are still there stay the same objects,
    /// so they stay open and chosen.
    fn read(&self) {
        let mut old: HashMap<String, Retained<Node>> = HashMap::new();
        for node in self.ivars().children.borrow_mut().take().into_iter().flatten() {
            old.insert(node.ivars().name.clone(), node);
        }
        let same = |entry: &Entry, node: &Node| node.is_dir() == entry.is_dir && node.ivars().path == entry.path;
        let children = match read_dir(&self.ivars().path) {
            Ok(entries) => entries
                .into_iter()
                .map(|entry| match old.remove(&entry.name).filter(|node| same(&entry, node)) {
                    Some(node) => node,
                    None => Node::new(entry.path, entry.name, if entry.is_dir { NodeKind::Folder } else { NodeKind::File }),
                })
                .collect(),
            Err(_) => vec![Node::new(PathBuf::new(), "Can't read this folder".to_owned(), NodeKind::Message)],
        };
        *self.ivars().children.borrow_mut() = Some(children);
    }

    fn child(&self, path: &Path) -> Option<Retained<Node>> {
        self.ivars().children.borrow().as_ref()?.iter().find(|n| n.ivars().path == path).cloned()
    }

    fn insert_first(&self, node: Retained<Node>) {
        self.ivars().children.borrow_mut().get_or_insert_default().insert(0, node);
    }
}

pub struct State {
    outline: OnceCell<Retained<Tree>>,
    title: OnceCell<Retained<NSTextField>>,
    view: OnceCell<Retained<NSView>>,
    root: RefCell<Option<Retained<Node>>>,
    on_event: RefCell<Option<Handler>>,
    /// Set while Escape ends the typing of a name.
    cancelled: Cell<bool>,
    /// Set while a name is typed. The row must not be replaced until that ends,
    /// so folders that change meanwhile wait in `waiting`.
    is_naming: Cell<bool>,
    waiting: RefCell<Vec<PathBuf>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteSidebar"]
    #[ivars = State]
    pub struct Sidebar;

    unsafe impl NSObjectProtocol for Sidebar {}

    unsafe impl NSOutlineViewDataSource for Sidebar {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn child_count(&self, _: &NSOutlineView, item: Option<&AnyObject>) -> isize {
            self.with_children(item, |c| c.len() as isize)
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn child_at(&self, _: &NSOutlineView, index: isize, item: Option<&AnyObject>) -> Retained<AnyObject> {
            self.with_children(item, |c| c[index as usize].clone().into_super().into_super())
        }

        #[unsafe(method(outlineView:isItemExpandable:))]
        fn is_expandable(&self, _: &NSOutlineView, item: &AnyObject) -> bool {
            item.downcast_ref::<Node>().is_some_and(Node::is_dir)
        }
    }

    unsafe impl NSControlTextEditingDelegate for Sidebar {
        #[unsafe(method(controlTextDidEndEditing:))]
        fn name_typed(&self, notification: &NSNotification) {
            if let Some(field) = notification.object().and_then(|o| o.downcast::<NSTextField>().ok()) {
                self.finish_naming(&field);
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn name_command(&self, control: &NSControl, _: &NSTextView, command: Sel) -> bool {
            let is_escape = command == sel!(cancelOperation:);
            if is_escape {
                self.ivars().cancelled.set(true);
                if let Some(window) = control.window() {
                    window.makeFirstResponder(Some(self.outline()));
                }
            }
            is_escape
        }
    }

    unsafe impl NSTextFieldDelegate for Sidebar {}

    unsafe impl NSOutlineViewDelegate for Sidebar {
        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn cell(&self, _: &NSOutlineView, _: Option<&NSTableColumn>, item: &AnyObject) -> Option<Retained<NSView>> {
            item.downcast_ref::<Node>().map(|node| self.new_cell(node))
        }

        #[unsafe(method_id(outlineView:rowViewForItem:))]
        fn row(&self, _: &NSOutlineView, _: &AnyObject) -> Option<Retained<NSTableRowView>> {
            let row: Retained<Row> = unsafe { msg_send![Row::alloc(self.mtm()), init] };
            Some(row.into_super())
        }

        #[unsafe(method(outlineView:shouldSelectItem:))]
        fn can_choose(&self, _: &NSOutlineView, item: &AnyObject) -> bool {
            item.downcast_ref::<Node>().is_some_and(|n| n.ivars().kind != NodeKind::Message)
        }

        #[unsafe(method(outlineViewItemWillExpand:))]
        fn will_expand(&self, notification: &NSNotification) {
            if let Some(node) = changed_node(notification).filter(|n| n.ivars().children.borrow().is_none()) {
                node.read();
                self.send(SidebarEvent::Listed);
            }
        }

        #[unsafe(method(outlineViewItemDidCollapse:))]
        fn did_collapse(&self, notification: &NSNotification) {
            if let Some(node) = changed_node(notification) {
                node.ivars().children.borrow_mut().take();
                self.send(SidebarEvent::Listed);
            }
        }
    }

    unsafe impl NSSplitViewDelegate for Sidebar {
        /// Only the content grows and shrinks with the window.
        #[unsafe(method(splitView:shouldAdjustSizeOfSubview:))]
        fn resizes_with_window(&self, _: &NSSplitView, view: &NSView) -> bool {
            !std::ptr::eq(view, self.view())
        }

        #[unsafe(method(splitView:constrainMinCoordinate:ofSubviewAt:))]
        fn smallest(&self, _: &NSSplitView, _: f64, _: isize) -> f64 {
            MIN_WIDTH
        }

        #[unsafe(method(splitView:constrainMaxCoordinate:ofSubviewAt:))]
        fn largest(&self, split: &NSSplitView, _: f64, _: isize) -> f64 {
            split.bounds().size.width * 0.6
        }
    }

    unsafe impl NSMenuDelegate for Sidebar {
        /// Fills the right-click menu to suit the row that was clicked.
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill_menu(&self, menu: &NSMenu) {
            menu.removeAllItems();
            if self.root().is_none() {
                return;
            }
            let add = |title: &str, action: Sel| {
                let item = unsafe {
                    menu.addItemWithTitle_action_keyEquivalent(&NSString::from_str(title), Some(action), ns_string!(""))
                };
                unsafe { item.setTarget(Some(self)) };
            };
            add("New File\u{2026}", sel!(newFile:));
            add("New Folder\u{2026}", sel!(newFolder:));
            menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
            add("Reveal in Finder", sel!(revealNode:));
            add("Copy Path", sel!(copyPath:));
            if self.clicked().is_some() {
                menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                add("Rename\u{2026}", sel!(renameNode:));
                add("Move to Trash", sel!(trashNode:));
            }
        }
    }

    impl Sidebar {
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, _: Option<&AnyObject>) {
            if let Some(node) = self.clicked() {
                self.click(&node, true);
            }
        }

        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, _: Option<&AnyObject>) {
            // The first click of the two already opened or closed a folder.
            if let Some(node) = self.clicked().filter(|n| !n.is_dir()) {
                self.click(&node, false);
            }
        }

        #[unsafe(method(newFile:))]
        fn new_file(&self, _: Option<&AnyObject>) {
            self.type_new_name(NodeKind::NewFile, self.clicked());
        }

        #[unsafe(method(newFolder:))]
        fn new_folder(&self, _: Option<&AnyObject>) {
            self.type_new_name(NodeKind::NewFolder, self.clicked());
        }

        #[unsafe(method(renameNode:))]
        fn rename_node(&self, _: Option<&AnyObject>) {
            if let Some(node) = self.clicked() {
                self.edit_name(&node);
            }
        }

        #[unsafe(method(trashNode:))]
        fn trash_node(&self, _: Option<&AnyObject>) {
            if let Some(node) = self.clicked() {
                self.trash_path(&node.ivars().path);
            }
        }

        #[unsafe(method(revealNode:))]
        fn reveal_node(&self, _: Option<&AnyObject>) {
            if let Some(node) = self.clicked().or_else(|| self.root()) {
                let urls = NSArray::from_retained_slice(&[file_url(&node.ivars().path)]);
                NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
            }
        }

        #[unsafe(method(copyPath:))]
        fn copy_path(&self, _: Option<&AnyObject>) {
            if let Some(node) = self.clicked().or_else(|| self.root()) {
                let board = NSPasteboard::generalPasteboard();
                board.clearContents();
                let path = NSString::from_str(&node.ivars().path.to_string_lossy());
                board.setString_forType(&path, unsafe { NSPasteboardTypeString });
            }
        }
    }
);

impl Sidebar {
    pub fn new(mtm: MainThreadMarker, height: f64) -> Retained<Self> {
        let state = State {
            outline: OnceCell::new(),
            title: OnceCell::new(),
            view: OnceCell::new(),
            root: RefCell::default(),
            on_event: RefCell::default(),
            cancelled: Cell::default(),
            is_naming: Cell::default(),
            waiting: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(state);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.build(height);
        this
    }

    fn build(&self, height: f64) {
        let mtm = self.mtm();
        let view = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, WIDTH, height));
        let top = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin;
        let heading = label(mtm, "EXPLORER", NSFont::systemFontOfSize(11.0));
        heading.setFrame(rect(20.0, height - 26.0, WIDTH - 80.0, 15.0));
        heading.setAutoresizingMask(top);
        let plus = icon_button(mtm, ns_string!("plus"), ns_string!("Open Folder or File (\u{2318}O)"), sel!(openFolder:));
        plus.setFrame(rect(WIDTH - 30.0, height - 28.0, 22.0, 22.0));
        plus.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin);
        let search = icon_button(mtm, ns_string!("magnifyingglass"), ns_string!("Search in All Files (\u{21e7}\u{2318}F)"), sel!(findInFolder:));
        search.setFrame(rect(WIDTH - 56.0, height - 28.0, 22.0, 22.0));
        search.setAutoresizingMask(plus.autoresizingMask());
        let title = label(mtm, "", NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightSemibold }));
        title.setFrame(rect(20.0, height - HEADER + 4.0, WIDTH - 24.0, 15.0));
        title.setAutoresizingMask(top);

        let outline: Retained<Tree> = unsafe { msg_send![Tree::alloc(mtm), initWithFrame: rect(0.0, 0.0, WIDTH, height - HEADER)] };
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("name"));
        outline.addTableColumn(&column);
        outline.setHeaderView(None);
        outline.setStyle(NSTableViewStyle::Plain);
        outline.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle);
        outline.setRowHeight(ROW);
        outline.setIntercellSpacing(NSSize::new(0.0, 0.0));
        outline.setIndentationPerLevel(10.0);
        // Otherwise it gets wider than the sidebar as folders are opened.
        outline.setAutoresizesOutlineColumn(false);
        unsafe {
            outline.setOutlineTableColumn(Some(&column));
            outline.setDataSource(Some(ProtocolObject::from_ref(self)));
            outline.setDelegate(Some(ProtocolObject::from_ref(self)));
            outline.setTarget(Some(self));
            outline.setAction(Some(sel!(rowClicked:)));
            outline.setDoubleAction(Some(sel!(rowDoubleClicked:)));
        }
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        unsafe { outline.setMenu(Some(&menu)) };

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(0.0, 0.0, WIDTH, height - HEADER));
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&outline));
        scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        outline.sizeLastColumnToFit();
        view.addSubview(&scroll);
        view.addSubview(&heading);
        view.addSubview(&plus);
        view.addSubview(&search);
        view.addSubview(&title);
        let state = self.ivars();
        let _ = (state.outline.set(outline), state.title.set(title), state.view.set(view));
        self.restyle();
    }

    /// Takes the colors of the theme in use.
    pub fn restyle(&self) {
        let (background, text) = (color(theme().sidebar_bg), color(theme().text));
        for view in self.view().subviews() {
            if let Some(scroll) = view.downcast_ref::<NSScrollView>() {
                scroll.setBackgroundColor(&background);
            } else if let Some(label) = view.downcast_ref::<NSTextField>() {
                label.setTextColor(Some(&text));
            } else if let Some(button) = view.downcast_ref::<NSButton>() {
                button.setContentTintColor(Some(&text));
            }
        }
        self.outline().setBackgroundColor(&background);
        self.draw_rows();
    }

    /// Shows which files changed since they were last looked at.
    pub fn show_dots(&self) {
        self.draw_rows();
    }

    fn draw_rows(&self) {
        let outline = self.outline();
        if self.ivars().is_naming.get() {
            return;
        }
        // Only the rows, so that folders stay open and the chosen row stays chosen.
        let rows = NSIndexSet::indexSetWithIndexesInRange(NSRange::new(0, outline.numberOfRows() as usize));
        outline.reloadDataForRowIndexes_columnIndexes(&rows, &NSIndexSet::indexSetWithIndex(0));
    }

    pub fn view(&self) -> &NSView {
        self.ivars().view.get().expect("built in new")
    }

    /// The view that takes the keyboard.
    pub fn outline(&self) -> &NSOutlineView {
        self.ivars().outline.get().expect("built in new")
    }

    pub fn on_event(&self, handler: impl Fn(SidebarEvent) + 'static) {
        *self.ivars().on_event.borrow_mut() = Some(Box::new(handler));
    }

    fn send(&self, event: SidebarEvent) {
        if let Some(handler) = &*self.ivars().on_event.borrow() {
            handler(event);
        }
    }

    /// The folder on show.
    pub fn folder(&self) -> Option<PathBuf> {
        self.root().map(|r| r.ivars().path.clone())
    }

    pub fn set_folder(&self, path: &Path) {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        if let Some(title) = self.ivars().title.get() {
            title.setStringValue(&NSString::from_str(&name.to_uppercase()));
        }
        let root = Node::new(path.to_owned(), name, NodeKind::Folder);
        root.read();
        *self.ivars().root.borrow_mut() = Some(root);
        self.outline().reloadData();
    }

    /// Opens the folders on the way to `path` and chooses its row. With `open`,
    /// also opens `path` itself. Returns false if it is not in this folder.
    pub fn show_path(&self, path: &Path, open: bool) -> bool {
        let Some(mut node) = self.root() else { return false };
        let Ok(rest) = path.strip_prefix(&node.ivars().path) else { return false };
        let mut at = node.ivars().path.clone();
        let outline = self.outline();
        for part in rest.components() {
            at.push(part);
            // A file made a moment ago may not be listed yet.
            let next = node.child(&at).or_else(|| {
                self.refresh(&node);
                node.child(&at)
            });
            let Some(next) = next else { return false };
            if at != path || open {
                unsafe { outline.expandItem(Some(&next)) };
            }
            node = next;
        }
        self.choose(&node);
        true
    }

    fn choose(&self, node: &Node) {
        let row = unsafe { self.outline().rowForItem(Some(node)) };
        if row >= 0 && self.outline().selectedRow() != row {
            self.outline().selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
            self.outline().scrollRowToVisible(row);
        }
    }

    /// Reads a folder again if its files are on show.
    pub fn refresh_path(&self, dir: &Path) {
        if self.ivars().is_naming.get() {
            self.ivars().waiting.borrow_mut().push(dir.to_owned());
            return;
        }
        let Some(mut node) = self.root() else { return };
        let Ok(rest) = dir.strip_prefix(&node.ivars().path) else { return };
        let mut at = node.ivars().path.clone();
        for part in rest.components() {
            at.push(part);
            let Some(next) = node.child(&at) else { return };
            node = next;
        }
        if node.ivars().children.borrow().is_some() {
            self.refresh(&node);
        }
    }

    fn refresh(&self, node: &Node) {
        let is_root = self.root().is_some_and(|r| std::ptr::eq(&*r, node));
        node.read();
        unsafe { self.outline().reloadItem_reloadChildren(if is_root { None } else { Some(node) }, true) };
    }

    fn root(&self) -> Option<Retained<Node>> {
        self.ivars().root.borrow().clone()
    }

    fn with_children<R>(&self, item: Option<&AnyObject>, f: impl FnOnce(&[Retained<Node>]) -> R) -> R {
        let root = self.root();
        let node = item.map_or(root.as_deref(), |i| i.downcast_ref::<Node>());
        let children = node.map(|n| n.ivars().children.borrow());
        f(children.as_ref().and_then(|c| c.as_deref()).unwrap_or(&[]))
    }

    fn node_at(&self, row: isize) -> Option<Retained<Node>> {
        self.outline().itemAtRow(row)?.downcast::<Node>().ok()
    }

    fn clicked(&self) -> Option<Retained<Node>> {
        self.node_at(self.outline().clickedRow()).filter(|n| matches!(n.ivars().kind, NodeKind::File | NodeKind::Folder))
    }

    /// Opens a file, or opens or closes a folder.
    fn click(&self, node: &Node, temporary: bool) {
        match node.ivars().kind {
            NodeKind::File => self.send(SidebarEvent::Open { path: node.ivars().path.clone(), temporary }),
            NodeKind::Folder => unsafe {
                if self.outline().isItemExpanded(Some(node)) {
                    self.outline().collapseItem(Some(node));
                } else {
                    self.outline().expandItem(Some(node));
                }
            },
            _ => {}
        }
    }

    /// Acts on the chosen row, for the keyboard.
    fn open_chosen(&self, temporary: bool) {
        if let Some(node) = self.node_at(self.outline().selectedRow()) {
            self.click(&node, temporary);
        }
    }

    fn new_cell(&self, node: &Node) -> Retained<NSView> {
        let mtm = self.mtm();
        let state = node.ivars();
        let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(mtm), rect(0.0, 0.0, WIDTH, ROW));
        let mut x = 2.0;
        if state.kind == NodeKind::File {
            let (symbol, tint) = match classify(&state.path, &[], false) {
                FileKind::Markdown => (ns_string!("text.alignleft"), theme().icon_markdown),
                FileKind::Image => (ns_string!("photo"), theme().icon_image),
                _ => (ns_string!("doc"), theme().icon_other),
            };
            if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(symbol, None) {
                let icon = NSImageView::imageViewWithImage(&image, mtm);
                icon.setContentTintColor(Some(&color(tint)));
                icon.setFrame(rect(x, 4.0, 14.0, 14.0));
                cell.addSubview(&icon);
                unsafe { cell.setImageView(Some(&icon)) };
            }
            x += 20.0;
        }
        let text = label(mtm, &state.name, NSFont::systemFontOfSize(13.0));
        if state.kind == NodeKind::Message {
            text.setTextColor(Some(&color(theme().tab_inactive_text)));
        }
        let dot = NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("circle.fill"), Some(ns_string!("Changed since you last looked")));
        let dot = dot.filter(|_| state.kind != NodeKind::Message && seen::is_changed(&state.path, node.is_dir()));
        let room = if dot.is_some() { 18.0 } else { 4.0 };
        if let Some(dot) = dot {
            let dot = NSImageView::imageViewWithImage(&dot, mtm);
            dot.setContentTintColor(Some(&color(theme().changed)));
            dot.setFrame(rect(WIDTH - 15.0, 8.0, 6.0, 6.0));
            dot.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            cell.addSubview(&dot);
        }
        text.setFrame(rect(x, 3.0, WIDTH - x - room, 16.0));
        text.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        cell.addSubview(&text);
        unsafe { cell.setTextField(Some(&text)) };
        cell.into_super()
    }

    /// Adds an empty row for the name of a new file or folder, in or next to `near`.
    fn type_new_name(&self, kind: NodeKind, near: Option<Retained<Node>>) {
        let (Some(root), outline) = (self.root(), self.outline()) else { return };
        let dir = match &near {
            Some(node) if node.is_dir() => node.clone(),
            Some(node) => unsafe { outline.parentForItem(Some(node)) }.and_then(|p| p.downcast().ok()).unwrap_or(root),
            None => root,
        };
        unsafe { outline.expandItem(Some(&dir)) };
        let node = Node::new(dir.ivars().path.clone(), String::new(), kind);
        dir.insert_first(node.clone());
        let is_root = self.root().is_some_and(|r| std::ptr::eq(&*r, &*dir));
        unsafe { outline.reloadItem_reloadChildren(if is_root { None } else { Some(&dir) }, true) };
        self.edit_name(&node);
    }

    fn edit_name(&self, node: &Node) {
        let outline = self.outline();
        let row = unsafe { outline.rowForItem(Some(node)) };
        if row < 0 {
            return;
        }
        outline.scrollRowToVisible(row);
        let cell = outline.viewAtColumn_row_makeIfNecessary(0, row, true).and_then(|c| c.downcast::<NSTableCellView>().ok());
        let Some(field) = cell.and_then(|c| unsafe { c.textField() }) else { return };
        field.setEditable(true);
        field.setDrawsBackground(true);
        field.setBackgroundColor(Some(&color(theme().input_bg)));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        self.ivars().cancelled.set(false);
        self.ivars().is_naming.set(true);
        if let Some(window) = outline.window() {
            window.makeFirstResponder(Some(&field));
        }
        // Choose the name without its ending, as Finder does.
        let name = &node.ivars().name;
        let stem = name.rfind('.').filter(|i| *i > 0 && !node.is_dir()).unwrap_or(name.len());
        if let Some(editor) = field.currentEditor() {
            editor.setSelectedRange(objc2_foundation::NSRange::new(0, name[..stem].encode_utf16().count()));
        }
    }

    fn finish_naming(&self, field: &NSTextField) {
        unsafe { field.setDelegate(None) };
        self.ivars().is_naming.set(false);
        let waiting = self.ivars().waiting.take();
        let Some(node) = self.node_at(self.outline().rowForView(field)) else { return };
        let name = field.stringValue().to_string();
        let state = node.ivars();
        let cancelled = self.ivars().cancelled.replace(false) || name == state.name;
        match state.kind {
            NodeKind::NewFile | NodeKind::NewFolder if cancelled => self.refresh_path(&state.path),
            NodeKind::NewFile => self.create(&state.path, &name, false),
            NodeKind::NewFolder => self.create(&state.path, &name, true),
            _ if cancelled => self.refresh_path(state.path.parent().unwrap_or(&state.path)),
            _ => self.rename_path(&state.path, &name),
        }
        waiting.iter().for_each(|dir| self.refresh_path(dir));
    }

    /// Every folder whose files are listed.
    pub fn listed(&self) -> HashSet<PathBuf> {
        fn add(node: &Node, out: &mut HashSet<PathBuf>) {
            if let Some(children) = &*node.ivars().children.borrow() {
                out.insert(node.ivars().path.clone());
                children.iter().filter(|c| c.is_dir()).for_each(|c| add(c, out));
            }
        }
        let mut out = HashSet::new();
        if let Some(root) = self.root() {
            add(&root, &mut out);
        }
        out
    }

    pub fn create(&self, dir: &Path, name: &str, folder: bool) {
        let path = dir.join(name);
        let made = match new_name_error(dir, name) {
            Some(reason) => Err(reason.to_owned()),
            // Neither of these replaces something that exists.
            None if folder => std::fs::create_dir(&path).map_err(|e| e.to_string()),
            None => std::fs::File::create_new(&path).map(|_| ()).map_err(|e| e.to_string()),
        };
        self.refresh_path(dir);
        match made {
            Err(reason) => self.send(SidebarEvent::Failed(reason)),
            Ok(()) if folder => {
                self.show_path(&path, false);
            }
            Ok(()) => self.send(SidebarEvent::Open { path, temporary: false }),
        }
    }

    pub fn rename_path(&self, from: &Path, name: &str) {
        let dir = from.parent().unwrap_or(Path::new("/"));
        let was_open = self.find(from).is_some_and(|n| unsafe { self.outline().isItemExpanded(Some(&n)) });
        let renamed = rename(from, name);
        self.refresh_path(dir);
        match renamed {
            Err(error) => self.send(SidebarEvent::Failed(error.to_string())),
            Ok(to) => {
                self.show_path(&to, was_open);
                self.send(SidebarEvent::Moved { from: from.to_owned(), to });
            }
        }
    }

    pub fn trash_path(&self, path: &Path) {
        match trash(path) {
            Ok(()) => self.send(SidebarEvent::Trashed(path.to_owned())),
            Err(error) => self.send(SidebarEvent::Failed(error.to_string())),
        }
        self.refresh_path(path.parent().unwrap_or(path));
    }

    /// The row for a path, if it is on show.
    fn find(&self, path: &Path) -> Option<Retained<Node>> {
        let mut node = self.root()?;
        let mut at = node.ivars().path.clone();
        for part in path.strip_prefix(&at).ok()?.components() {
            at.push(part);
            node = node.child(&at)?;
        }
        Some(node)
    }

    #[cfg(feature = "drive")]
    pub fn click_path(&self, path: &Path, temporary: bool) {
        let node = self.find(path).expect("the row is on show");
        self.click(&node, temporary);
    }

    /// Starts typing a name for a row, or with `new` for a new file near it.
    #[cfg(feature = "drive")]
    pub fn start_name(&self, path: &Path, new: bool) {
        let node = self.find(path).expect("the row is on show");
        if new {
            self.type_new_name(NodeKind::NewFile, Some(node));
        } else {
            self.edit_name(&node);
        }
    }

    /// Types the name and presses Return, or Escape if there is no name.
    #[cfg(feature = "drive")]
    pub fn finish_name(&self, name: Option<&str>) {
        let window = self.outline().window().expect("in a window");
        let editor = window.firstResponder().and_then(|r| r.downcast::<NSTextView>().ok()).expect("a name is being typed");
        if let Some(name) = name {
            unsafe { editor.selectAll(None) };
            let () = unsafe { msg_send![&editor, insertText: &*NSString::from_str(name)] };
        }
        let key = if name.is_some() { sel!(insertNewline:) } else { sel!(cancelOperation:) };
        let () = unsafe { msg_send![&editor, doCommandBySelector: key] };
    }

    /// Every row: two spaces for each level, then `>` or `v` for folders.
    #[cfg(feature = "drive")]
    pub fn click_plus(&self) {
        let mut buttons = self.view().subviews().iter().filter_map(|v| v.downcast::<NSButton>().ok()).collect::<Vec<_>>().into_iter();
        let plus = buttons.find(|b| b.action() == Some(sel!(openFolder:)));
        unsafe { plus.expect("the sidebar has a plus button").performClick(None) };
    }

    #[cfg(feature = "drive")]
    pub fn rows(&self) -> Vec<String> {
        let outline = self.outline();
        let row = |i: isize| {
            let node = self.node_at(i)?;
            let mark = match (node.is_dir(), unsafe { outline.isItemExpanded(Some(&node)) }) {
                (false, _) => "",
                (true, true) => "v",
                (true, false) => ">",
            };
            Some(format!("{}{mark}{}", "  ".repeat(outline.levelForRow(i) as usize), node.ivars().name))
        };
        (0..outline.numberOfRows()).filter_map(row).collect()
    }

    /// The names of the rows with a dot.
    #[cfg(feature = "drive")]
    pub fn dots(&self) -> Vec<String> {
        let outline = self.outline();
        let has_dot = |row: isize| {
            let cell = outline.viewAtColumn_row_makeIfNecessary(0, row, true);
            let views = cell.map(|c| c.subviews());
            let dot = views.iter().flatten().find(|v| v.downcast_ref::<NSImageView>().is_some_and(|i| i.frame().size.width < 10.0));
            // One that is cut off counts for nothing.
            dot.is_some_and(|d| d.convertRect_toView(d.bounds(), Some(outline)).max().x + 4.0 < outline.visibleRect().max().x)
        };
        (0..outline.numberOfRows()).filter(|r| has_dot(*r)).filter_map(|r| Some(self.node_at(r)?.ivars().name.clone())).collect()
    }

    #[cfg(feature = "drive")]
    pub fn name_width(&self) -> f64 {
        self.outline().tableColumns().firstObject().map_or(0.0, |c| c.width())
    }

    #[cfg(feature = "drive")]
    pub fn chosen(&self) -> Option<PathBuf> {
        Some(self.node_at(self.outline().selectedRow())?.ivars().path.clone())
    }
}

define_class!(
    #[unsafe(super(NSOutlineView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteTree"]
    pub struct Tree;

    impl Tree {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let sidebar = self.target().and_then(|t| t.downcast::<Sidebar>().ok());
            let key = event.charactersIgnoringModifiers().map(|c| c.to_string());
            match (key.as_deref(), sidebar) {
                (Some("\r" | "\u{3}"), Some(sidebar)) => sidebar.open_chosen(false),
                (Some(" "), Some(sidebar)) => sidebar.open_chosen(true),
                _ => unsafe { msg_send![super(self), keyDown: event] },
            }
        }
    }
);

define_class!(
    /// Draws the chosen row in the theme's colors.
    #[unsafe(super(NSTableRowView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PeekabyteRow"]
    pub struct Row;

    impl Row {
        #[unsafe(method(drawSelectionInRect:))]
        fn draw_selection(&self, _: NSRect) {
            let c = if self.isEmphasized() { theme().row_focused } else { theme().row_chosen };
            color(c).set();
            NSRectFill(self.bounds());
        }
    }
);

fn changed_node(notification: &NSNotification) -> Option<Retained<Node>> {
    let info = notification.userInfo()?;
    info.objectForKey(ns_string!("NSObject"))?.downcast::<Node>().ok()
}

pub fn label(mtm: MainThreadMarker, text: &str, font: Retained<NSFont>) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&font));
    let text_color: Retained<NSColor> = color(theme().text);
    label.setTextColor(Some(&text_color));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label
}

/// A small button with one of the symbols of macOS, which does the same as a
/// menu command. The name shows when the pointer rests on it.
pub fn icon_button(mtm: MainThreadMarker, symbol: &NSString, name: &NSString, action: Sel) -> Retained<NSButton> {
    // Without a target, the action goes to the app delegate.
    let button = unsafe { NSButton::buttonWithTitle_target_action(name, None, Some(action), mtm) };
    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(symbol, Some(name)) {
        button.setImage(Some(&image));
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(14.0, unsafe { NSFontWeightRegular });
        button.setSymbolConfiguration(Some(&size));
    }
    button.setToolTip(Some(name));
    button.setContentTintColor(Some(&color(theme().text)));
    // A background only under the pointer, as VS Code has.
    button.setBezelStyle(NSBezelStyle::AccessoryBarAction);
    button.setShowsBorderOnlyWhileMouseInside(true);
    button
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}
