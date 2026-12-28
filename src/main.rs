mod obs;
mod placement;
mod render;
mod settings;
mod search;
mod update;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use sv::prelude::*;

const APP_ID: &str = "dev.mditor.Mditor";
const MAX_WIDTH: i32 = 700;

const FONT_MIN: i32 = -3;
const FONT_MAX: i32 = 12;

thread_local! {
    static FONT_OFFSET: Cell<i32> = const { Cell::new(0) };
    /// User-chosen default size in pt; None follows the system font.
    static FONT_BASE: Cell<Option<f64>> = const { Cell::new(None) };
    static FONT_CSS: gtk::CssProvider = gtk::CssProvider::new();
    static WINDOWS: RefCell<Vec<Rc<Window>>> = const { RefCell::new(Vec::new()) };
}

struct Window {
    win: gtk::ApplicationWindow,
    notebook: gtk::Notebook,
    view_btn: gtk::ToggleButton,
    edit_btn: gtk::ToggleButton,
    title: gtk::Button,
    filename: gtk::Label,
    outline: gtk::ScrolledWindow,
    headings: gtk::Box,
    search: search::Search,
    docs: RefCell<Vec<Rc<Doc>>>,
    syncing: Cell<bool>,
}

struct Doc {
    win: Weak<Window>,
    page: gtk::Stack,
    layout: gtk::Box,
    buffer: sv::Buffer,
    edit: sv::View,
    preview: gtk::TextView,
    tags: render::Tags,
    file: RefCell<Option<gio::File>>,
    stale: Cell<bool>,
    rendered: RefCell<render::Rendered>,
    link_cb: RefCell<Option<render::LinkCb>>,
    label: gtk::Label,
    placeholder: gtk::Label,
    status: gtk::Label,
    activity: RefCell<Option<glib::SourceId>>,
    last_render_width: Cell<i32>,
    resize_timer: RefCell<Option<glib::SourceId>>,
}

fn centered(sw: &gtk::ScrolledWindow, view: &impl IsA<gtk::TextView>, placeholder: Option<&gtk::Label>) {
    let view = view.as_ref().downgrade();
    let placeholder = placeholder.map(ObjectExt::downgrade);
    let resize_pending = Rc::new(Cell::new(false));
    sw.add_css_class("mditor");
    sw.hadjustment().connect_notify_local(Some("page-size"), move |adjustment, _| {
        if resize_pending.replace(true) {
            return;
        }
        let (view, placeholder, adjustment, resize_pending) = (
            view.clone(),
            placeholder.clone(),
            adjustment.downgrade(),
            resize_pending.clone(),
        );
        // Changing text margins during GTK's scroll layout invalidates its onscreen lines.
        glib::idle_add_local_once(move || {
            resize_pending.set(false);
            let (Some(view), Some(adjustment)) = (view.upgrade(), adjustment.upgrade()) else { return };
            let margin = ((adjustment.page_size() as i32 - MAX_WIDTH) / 2).max(24);
            if view.left_margin() != margin {
                view.set_left_margin(margin);
                view.set_right_margin(margin);
                if let Some(label) = placeholder.and_then(|label| label.upgrade()) {
                    label.set_margin_start(margin);
                }
            }
        });
    });
}

// ---------------------------------------------------------------- Window

impl Window {
    fn new(app: &gtk::Application) -> Rc<Window> {
        let notebook = gtk::Notebook::builder().scrollable(true).show_border(false).build();

        let view_btn = gtk::ToggleButton::with_label("View");
        let edit_btn = gtk::ToggleButton::with_label("Edit");
        edit_btn.set_group(Some(&view_btn));
        let toggles = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        toggles.add_css_class("mode-switch");
        for button in [&view_btn, &edit_btn] {
            button.add_css_class("flat");
            button.set_tooltip_text(Some("Switch View/Edit (Ctrl+E)"));
        }
        toggles.append(&view_btn);
        toggles.append(&edit_btn);

        let open_btn = gtk::Button::from_icon_name("document-open-symbolic");
        open_btn.set_action_name(Some("win.open"));
        open_btn.set_tooltip_text(Some("Open (Ctrl+O)"));
        let new_btn = gtk::Button::from_icon_name("list-add-symbolic");
        new_btn.set_action_name(Some("app.new-window"));
        new_btn.set_tooltip_text(Some("New document (Ctrl+N)"));

        let filename = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(30)
            .build();
        let title = gtk::Button::builder().child(&filename).action_name("win.rename").build();
        title.add_css_class("flat");
        title.add_css_class("document-title");

        let menu = gio::Menu::new();
        let document = gio::Menu::new();
        document.append(Some("Find…"), Some("win.find"));
        document.append(Some("Find and Replace…"), Some("win.replace"));
        document.append(Some("Heading Outline"), Some("win.outline"));
        document.append(Some("Save As…"), Some("win.save-as"));
        document.append(Some("Export Plain Text…"), Some("win.export"));
        menu.append_section(None, &document);
        let theme = gio::Menu::new();
        for (label, value) in [("System", "system"), ("Light", "light"), ("Dark", "dark")] {
            theme.append(Some(label), Some(&format!("app.theme::{value}")));
        }
        menu.append_submenu(Some("Theme"), &theme);
        let zoom = gio::Menu::new();
        zoom.append(Some("Increase Font Size"), Some("app.zoom-in"));
        zoom.append(Some("Decrease Font Size"), Some("app.zoom-out"));
        zoom.append(Some("Reset Font Size"), Some("app.zoom-reset"));
        zoom.append(Some("Default Font Size…"), Some("app.font-default"));
        menu.append_section(None, &zoom);
        menu.append(Some("Check for Updates…"), Some("app.check-updates"));
        menu.append(Some("Check for Updates on Startup"), Some("app.auto-update"));
        menu.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
        menu.append(Some("About mditor"), Some("app.about"));
        let menu_btn = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).build();

        for button in [&new_btn, &open_btn] {
            button.add_css_class("flat");
        }
        menu_btn.add_css_class("flat");
        menu_btn.set_tooltip_text(Some("Document and app options"));
        let header = gtk::HeaderBar::new();
        header.add_css_class("document-header");
        header.set_title_widget(Some(&title));
        header.pack_start(&new_btn);
        header.pack_start(&open_btn);
        header.pack_end(&menu_btn);
        header.pack_end(&toggles);

        let search = search::Search::new();
        let headings = gtk::Box::new(gtk::Orientation::Vertical, 2);
        headings.add_css_class("heading-outline");
        let outline = gtk::ScrolledWindow::builder()
            .visible(false)
            .hexpand(false)
            .width_request(215)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&headings)
            .build();
        notebook.set_hexpand(true);
        notebook.set_vexpand(true);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.append(&notebook);
        body.append(&outline);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&search.panel);
        content.append(&body);

        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .child(&content)
            .build();
        win.set_titlebar(Some(&header));
        placement::apply(&win);

        let w = Rc::new(Window {
            win,
            notebook,
            view_btn,
            edit_btn,
            title,
            filename,
            outline,
            headings,
            search,
            docs: RefCell::new(vec![]),
            syncing: Cell::new(false),
        });
        w.wire();
        WINDOWS.with(|ws| ws.borrow_mut().push(w.clone()));
        w
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let add = |name: &str, f: fn(&Rc<Window>)| {
            let a = gio::SimpleAction::new(name, None);
            let weak = weak.clone();
            a.connect_activate(move |_, _| {
                if let Some(w) = weak.upgrade() {
                    f(&w);
                }
            });
            self.win.add_action(&a);
        };
        add("toggle", |w| {
            if let Some(d) = w.cur() {
                d.set_mode(!d.is_view());
            }
        });
        add("save", |w| {
            if let Some(d) = w.cur() {
                d.save(None)
            }
        });
        add("save-as", |w| {
            if let Some(d) = w.cur() {
                d.save_as(None)
            }
        });
        add("rename", |w| {
            if let Some(d) = w.cur() {
                d.rename(&w.title);
            }
        });
        add("find", |w| w.search.open(w, false));
        add("replace", |w| w.search.open(w, true));
        add("outline", |w| w.toggle_outline());
        add("export", |w| {
            if let Some(d) = w.cur() {
                d.export_text();
            }
        });
        add("shortcuts", |w| {
            gtk::AlertDialog::builder()
                .message("Keyboard Shortcuts")
                .detail("Ctrl+N   New document
Ctrl+T   New tab
Ctrl+O   Open
Ctrl+S   Save
Ctrl+Shift+S   Save as
Ctrl+E   Switch View/Edit
Ctrl+F   Find
Ctrl+H   Find and replace
Ctrl+Shift+O   Heading outline
Ctrl+W   Close tab")
                .build()
                .show(Some(&w.win));
        });
        self.search.wire(self);
        add("open", |w| w.open_dialog());
        add("new-tab", |w| {
            w.add_doc(None);
        });
        add("close-tab", |w| {
            if let Some(d) = w.cur() {
                w.close_doc(&d)
            }
        });
        add("next-tab", |w| w.notebook.next_page());
        add("prev-tab", |w| w.notebook.prev_page());

        for (btn, view) in [(&self.view_btn, true), (&self.edit_btn, false)] {
            let weak = weak.clone();
            btn.connect_toggled(move |b| {
                let Some(w) = weak.upgrade() else { return };
                if b.is_active() && !w.syncing.get() {
                    if let Some(d) = w.cur() {
                        d.set_mode(view);
                    }
                }
            });
        }

        self.notebook.connect_switch_page({
            let weak = weak.clone();
            move |_, page, _| {
                let Some(w) = weak.upgrade() else { return };
                let doc = w.docs.borrow().iter().find(|d| d.layout.upcast_ref::<gtk::Widget>() == page).cloned();
                if let Some(d) = doc {
                    w.sync(&d);
                    w.rebuild_outline(&d);
                    w.search.clear_feedback();
                }
            }
        });

        if let Some(s) = gtk::Settings::default() {
            for prop in ["gtk-theme-name", "gtk-application-prefer-dark-theme"] {
                let weak = weak.clone();
                s.connect_notify_local(Some(prop), move |_, _| {
                    let weak = weak.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(w) = weak.upgrade() {
                            for d in w.docs.borrow().iter() {
                                d.apply_scheme(&w.win);
                            }
                        }
                    });
                });
            }
        }

        self.win.connect_close_request({
            let weak = weak.clone();
            move |_| {
                let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
                let dirty = w.docs.borrow().iter().find(|d| d.buffer.is_modified()).cloned();
                let Some(d) = dirty else { return glib::Propagation::Proceed };
                let w2 = w.clone();
                w.ask_save(&d, Rc::new(move || w2.win.close()));
                glib::Propagation::Stop
            }
        });

        self.win.connect_destroy(|win| {
            WINDOWS.with(|ws| ws.borrow_mut().retain(|w| w.win.upcast_ref::<gtk::Window>() != win.upcast_ref::<gtk::Window>()));
        });

        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_drop({
            let weak = weak.clone();
            move |_, v, _, _| {
                let (Some(w), Ok(list)) = (weak.upgrade(), v.get::<gdk::FileList>()) else { return false };
                for f in list.files() {
                    w.add_doc(Some(f));
                }
                true
            }
        });
        self.win.add_controller(drop);

        // Ctrl+Tab must beat the text views' focus-cycling bindings.
        let keys = gtk::ShortcutController::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        for (trigger, action) in [("<Ctrl>Tab|<Ctrl>Page_Down", "win.next-tab"), ("<Ctrl><Shift>ISO_Left_Tab|<Ctrl>Page_Up", "win.prev-tab")] {
            if let Some(t) = gtk::ShortcutTrigger::parse_string(trigger) {
                keys.add_shortcut(gtk::Shortcut::new(Some(t), Some(gtk::NamedAction::new(action))));
            }
        }
        self.win.add_controller(keys);
    }

    fn cur(&self) -> Option<Rc<Doc>> {
        let page = self.notebook.nth_page(self.notebook.current_page())?;
        self.docs.borrow().iter().find(|d| d.layout.upcast_ref::<gtk::Widget>() == &page).cloned()
    }

    /// Reflect `doc`'s mode and name in the header.
    fn sync(&self, doc: &Rc<Doc>) {
        self.syncing.set(true);
        let v = doc.is_view();
        self.view_btn.set_active(v);
        self.edit_btn.set_active(!v);
        self.syncing.set(false);
        let m = if doc.buffer.is_modified() { "• " } else { "" };
        let n = doc.display_name();
        self.filename.set_text(&format!("{m}{n}"));
        self.title.set_tooltip_text(Some(if doc.file.borrow().is_some() {
            "Rename document"
        } else {
            "Save document (Ctrl+S)"
        }));
        self.win.set_title(Some(&n));
    }

    fn toggle_outline(self: &Rc<Self>) {
        self.outline.set_visible(!self.outline.is_visible());
        if let Some(doc) = self.cur() {
            self.rebuild_outline(&doc);
        }
    }

    fn rebuild_outline(&self, doc: &Rc<Doc>) {
        if !self.outline.is_visible() {
            return;
        }
        while let Some(child) = self.headings.first_child() {
            self.headings.remove(&child);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let title = gtk::Label::new(Some("Heading Outline"));
        title.set_hexpand(true);
        title.set_xalign(0.0);
        title.add_css_class("outline-title");
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("flat");
        close.set_action_name(Some("win.outline"));
        close.set_tooltip_text(Some("Close outline"));
        row.append(&title);
        row.append(&close);
        self.headings.append(&row);

        let source = doc.source_text();
        let parser = pulldown_cmark::Parser::new(&source).into_offset_iter();
        use pulldown_cmark::{Event, Tag, TagEnd};
        let mut heading = None;
        let mut has_headings = false;
        let (mut source_offset, mut line) = (0, 0);
        for (event, range) in parser {
            match event {
                Event::Start(Tag::Heading { level, .. }) => {
                    line += source[source_offset..range.start].bytes().filter(|b| *b == b'\n').count();
                    source_offset = range.start;
                    heading = Some((level as i32, line, String::new()));
                }
                Event::Text(text) | Event::Code(text) => {
                    if let Some((_, _, label)) = &mut heading {
                        label.push_str(&text);
                    }
                }
                Event::End(TagEnd::Heading(_)) => {
                    let Some((level, line, label)) = heading.take() else { continue };
                    has_headings = true;
                    let text = gtk::Label::new(Some(if label.is_empty() { "Untitled heading" } else { &label }));
                    text.set_xalign(0.0);
                    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    text.set_margin_start((level - 1) * 10);
                    let button = gtk::Button::builder().child(&text).build();
                    button.add_css_class("flat");
                    button.set_tooltip_text(Some(&label));
                    let doc = Rc::downgrade(doc);
                    button.connect_clicked(move |_| {
                        let Some(doc) = doc.upgrade() else { return };
                        if doc.is_view() {
                            Self::jump_preview(&doc, line);
                        } else if let Some(iter) = doc.buffer.iter_at_line(line as i32) {
                            doc.buffer.place_cursor(&iter);
                            doc.edit.grab_focus();
                            Doc::scroll_to_offset(doc.edit.upcast_ref(), iter.offset());
                        }
                    });
                    self.headings.append(&button);
                }
                _ => {}
            }
        }
        if !has_headings {
            let empty = gtk::Label::new(Some("No headings"));
            empty.add_css_class("dim-label");
            self.headings.append(&empty);
        }
    }

    fn jump_preview(doc: &Doc, line: usize) {
        if doc.stale.get() {
            doc.render_preview();
        }
        doc.preview.grab_focus();
        Doc::scroll_to_offset(&doc.preview, doc.rendered.borrow().offset_for_line(line));
    }

    fn refresh(&self) {
        if let Some(d) = self.cur() {
            self.sync(&d);
        }
    }

    fn add_doc(self: &Rc<Self>, file: Option<gio::File>) -> Rc<Doc> {
        if let Some(f) = &file {
            let existing = self.docs.borrow().iter().find(|d| d.file.borrow().as_ref().is_some_and(|g| g.equal(f))).cloned();
            if let Some(d) = existing {
                self.notebook.set_current_page(self.notebook.page_num(&d.layout));
                return d;
            }
            if let Some(d) = self.cur().filter(|d| d.is_pristine()) {
                d.load(f.clone());
                return d;
            }
        }
        let doc = Doc::new(self);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("flat");
        close.set_focus_on_click(false);
        let tab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tab.append(&doc.label);
        tab.append(&close);
        close.connect_clicked({
            let (w, d) = (Rc::downgrade(self), doc.clone());
            move |_| {
                if let Some(w) = w.upgrade() {
                    w.close_doc(&d)
                }
            }
        });
        self.docs.borrow_mut().push(doc.clone());
        let n = self.notebook.append_page(&doc.layout, Some(&tab));
        self.notebook.set_tab_reorderable(&doc.layout, true);
        self.notebook.set_current_page(Some(n));
        self.notebook.set_show_tabs(self.docs.borrow().len() > 1);
        doc.apply_scheme(&self.win);
        match file {
            Some(f) => doc.load(f),
            None => {
                doc.update_title();
                doc.set_mode(false);
                doc.edit.grab_focus();
            }
        }
        doc
    }

    fn ask_save(self: &Rc<Self>, doc: &Rc<Doc>, then: Rc<dyn Fn()>) {
        self.notebook.set_current_page(self.notebook.page_num(&doc.layout));
        let dlg = gtk::AlertDialog::builder()
            .message(format!("Save changes to “{}”?", doc.display_name()))
            .detail("Your changes will be lost if you don't save them.")
            .buttons(["Cancel", "Discard", "Save"])
            .cancel_button(0)
            .default_button(2)
            .build();
        let d = doc.clone();
        dlg.choose(Some(&self.win), gio::Cancellable::NONE, move |r| match r {
            Ok(1) => {
                d.buffer.set_modified(false);
                then();
            }
            Ok(2) => d.save(Some(Box::new(move || then()))),
            _ => {}
        });
    }

    fn close_doc(self: &Rc<Self>, doc: &Rc<Doc>) {
        let (w, d) = (self.clone(), doc.clone());
        let remove: Rc<dyn Fn()> = Rc::new(move || w.remove_doc(&d));
        if doc.buffer.is_modified() {
            self.ask_save(doc, remove);
        } else {
            remove();
        }
    }

    fn remove_doc(&self, doc: &Rc<Doc>) {
        if let Some(n) = self.notebook.page_num(&doc.layout) {
            self.notebook.remove_page(Some(n));
        }
        self.docs.borrow_mut().retain(|d| !Rc::ptr_eq(d, doc));
        let n = self.docs.borrow().len();
        self.notebook.set_show_tabs(n > 1);
        if n == 0 {
            self.win.close();
        } else {
            self.refresh();
        }
    }

    fn open_dialog(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Markdown"));
        for p in ["*.md", "*.markdown", "*.mdown", "*.txt"] {
            filter.add_pattern(p);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dlg = gtk::FileDialog::builder().title("Open").filters(&filters).build();
        let w = self.clone();
        dlg.open_multiple(Some(&self.win), gio::Cancellable::NONE, move |r| {
            let Ok(list) = r else { return };
            for i in 0..list.n_items() {
                if let Some(f) = list.item(i).and_downcast::<gio::File>() {
                    w.add_doc(Some(f));
                }
            }
        });
    }

    fn error(&self, msg: &str) {
        gtk::AlertDialog::builder().message(msg).build().show(Some(&self.win));
    }
}

// ------------------------------------------------------------------- Doc

impl Doc {
    fn new(window: &Rc<Window>) -> Rc<Doc> {
        let buffer = sv::Buffer::new(None);
        if let Some(l) = sv::LanguageManager::default().language("markdown") {
            buffer.set_language(Some(&l));
        }
        buffer.set_highlight_matching_brackets(false);

        let edit = sv::View::with_buffer(&buffer);
        edit.set_wrap_mode(gtk::WrapMode::WordChar);
        edit.set_monospace(true);
        edit.set_auto_indent(true);
        edit.set_top_margin(42);
        edit.set_pixels_inside_wrap(6);
        edit.set_pixels_below_lines(4);
        edit.set_bottom_margin(16);
        edit.set_left_margin(24);
        edit.set_right_margin(24);
        let edit_sw = gtk::ScrolledWindow::builder().child(&edit).build();

        let placeholder = gtk::Label::new(Some("Start writing, or drop a .md file here"));
        placeholder.add_css_class("empty-document");
        placeholder.set_can_target(false);
        placeholder.set_halign(gtk::Align::Start);
        placeholder.set_valign(gtk::Align::Start);
        placeholder.set_margin_top(67);
        placeholder.set_margin_start(24);
        centered(&edit_sw, &edit, Some(&placeholder));
        let editor = gtk::Overlay::builder().child(&edit_sw).build();
        editor.add_overlay(&placeholder);

        let preview = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(42)
            .pixels_inside_wrap(6)
            .css_classes(["document-preview"])
            .bottom_margin(32)
            .left_margin(24)
            .right_margin(24)
            .build();
        let preview_sw = gtk::ScrolledWindow::builder().child(&preview).build();
        centered(&preview_sw, &preview, None);
        let tags = render::Tags::new(&preview.buffer());

        let page = gtk::Stack::new();
        page.add_named(&editor, Some("edit"));
        page.add_named(&preview_sw, Some("view"));

        let status = gtk::Label::new(None);
        status.add_css_class("document-status");
        status.set_halign(gtk::Align::Start);
        let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.set_vexpand(true);
        layout.append(&page);
        layout.append(&status);

        let label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(8)
            .max_width_chars(24)
            .build();

        let d = Rc::new(Doc {
            win: Rc::downgrade(window),
            page,
            layout,
            buffer,
            edit,
            preview,
            tags,
            file: RefCell::new(None),
            stale: Cell::new(true),
            rendered: RefCell::new(Default::default()),
            link_cb: RefCell::new(None),
            label,
            placeholder,
            status,
            activity: RefCell::new(None),
            last_render_width: Cell::new(0),
            resize_timer: RefCell::new(None),
        });

        preview_sw.hadjustment().connect_notify_local(Some("page-size"), {
            let weak = Rc::downgrade(&d);
            move |a, _| {
                let Some(d) = weak.upgrade() else { return };
                let pz = a.page_size() as i32;
                let m = ((pz - MAX_WIDTH) / 2).max(24);
                let content_width = (pz - 2 * m).clamp(50, MAX_WIDTH);
                if content_width > 50 && content_width != d.last_render_width.get() {
                    if let Some(src) = d.resize_timer.borrow_mut().take() {
                        src.remove();
                    }
                    let weak2 = weak.clone();
                    let src = glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
                        if let Some(d) = weak2.upgrade() {
                            d.resize_timer.borrow_mut().take();
                            if d.is_view() {
                                d.render_preview();
                            } else {
                                d.stale.set(true);
                            }
                        }
                        glib::ControlFlow::Break
                    });
                    *d.resize_timer.borrow_mut() = Some(src);
                }
            }
        });
        d.wire();
        d
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        {
            let weak = weak.clone();
            let cb: render::LinkCb = Rc::new(move |u: &str| {
                if let Some(d) = weak.upgrade() {
                    d.follow(u);
                }
            });
            *self.link_cb.borrow_mut() = Some(cb);
        }
        self.buffer.connect_changed({
            let weak = weak.clone();
            move |_| {
                if let Some(d) = weak.upgrade() {
                    d.stale.set(true);
                    d.placeholder.set_visible(d.buffer.char_count() == 0);
                    if d.edit.has_focus() {
                        d.queue_activity();
                    } else {
                        d.update_status();
                    }
                }
            }
        });
        self.buffer.connect_modified_changed({
            let weak = weak.clone();
            move |_| {
                if let Some(d) = weak.upgrade() {
                    d.update_title();
                }
            }
        });

        let click = gtk::GestureClick::new();
        click.connect_released({
            let weak = weak.clone();
            move |_, _, x, y| {
                let Some(d) = weak.upgrade() else { return };
                if d.preview.buffer().has_selection() {
                    return;
                }
                if let Some(url) = d.link_at(x, y) {
                    d.follow(&url);
                } else if let Some(off) = d.offset_at(x, y) {
                    if let Some(f) = d.rendered.borrow().fold_at(off) {
                        f.toggle();
                    }
                }
            }
        });
        self.preview.add_controller(click);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion({
            let weak = weak.clone();
            move |_, x, y| {
                let Some(d) = weak.upgrade() else { return };
                let fold = d.offset_at(x, y).is_some_and(|o| d.rendered.borrow().fold_at(o).is_some());
                let c = if fold || d.link_at(x, y).is_some() { "pointer" } else { "text" };
                d.preview.set_cursor_from_name(Some(c));
            }
        });
        self.preview.add_controller(motion);
    }

    fn follow(&self, url: &str) {
        let Some(w) = self.win.upgrade() else { return };
        if let Some(t) = url.strip_prefix("wiki:") {
            let (name, frag) = t.split_once('#').unwrap_or((t, ""));
            if name.is_empty() {
                self.goto_heading(frag);
                return;
            }
            let Some(base) = self.base_dir() else { return };
            if let Some(p) = obs::resolve_note(&base, name) {
                let d = w.add_doc(Some(gio::File::for_path(p)));
                if !frag.is_empty() {
                    d.goto_heading(frag);
                }
            }
            return;
        }
        if let Some(frag) = url.strip_prefix('#') {
            let frag = glib::uri_unescape_string(frag, None::<&str>).map(|s| s.to_string()).unwrap_or_else(|| frag.to_string());
            self.goto_heading(&frag);
            return;
        }
        if url.contains(':') {
            let _ = gio::AppInfo::launch_default_for_uri(url, gio::AppLaunchContext::NONE);
            return;
        }
        let (rel, frag) = url.split_once('#').unwrap_or((url, ""));
        let rel = glib::uri_unescape_string(rel, None::<&str>).map(|s| s.to_string()).unwrap_or_else(|| rel.to_string());
        let Some(base) = self.base_dir() else { return };
        let p = base.join(&rel);
        if rel.is_empty() || !p.is_file() {
            return;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        if matches!(ext.as_str(), "md" | "markdown" | "txt" | "mdown") {
            let d = w.add_doc(Some(gio::File::for_path(p)));
            if !frag.is_empty() {
                d.goto_heading(frag);
            }
        } else {
            let _ = gio::AppInfo::launch_default_for_uri(&gio::File::for_path(p).uri(), gio::AppLaunchContext::NONE);
        }
    }

    fn goto_heading(&self, frag: &str) {
        if !self.is_view() {
            self.set_mode(true);
        }
        if self.stale.get() {
            self.render_preview();
        }
        let off = self.rendered.borrow().heading_offset(frag);
        if let Some(off) = off {
            Self::scroll_to_offset(&self.preview, off);
        }
    }

    fn offset_at(&self, x: f64, y: f64) -> Option<i32> {
        let (bx, by) = self.preview.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        Some(self.preview.iter_at_location(bx, by)?.offset())
    }

    fn link_at(&self, x: f64, y: f64) -> Option<String> {
        let (bx, by) = self.preview.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let it = self.preview.iter_at_location(bx, by)?;
        self.rendered.borrow().link_at(it.offset()).map(str::to_string)
    }

    fn apply_scheme(&self, win: &gtk::ApplicationWindow) {
        let fg = win.color();
        let dark = fg.red() + fg.green() + fg.blue() > 1.5;
        let ids: &[&str] = if dark { &["Adwaita-dark", "oblivion"] } else { &["Adwaita", "classic"] };
        let m = sv::StyleSchemeManager::default();
        if let Some(s) = ids.iter().find_map(|i| m.scheme(i)) {
            self.buffer.set_style_scheme(Some(&s));
        }
        self.tags.refresh_theme(&self.preview);
    }

    fn display_name(&self) -> String {
        self.file
            .borrow()
            .as_ref()
            .and_then(|f| f.basename())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into())
    }

    fn update_title(&self) {
        let m = if self.buffer.is_modified() { "• " } else { "" };
        self.label.set_text(&format!("{m}{}", self.display_name()));
        if self.activity.borrow().is_none() {
            self.update_status();
        }
        if let Some(w) = self.win.upgrade() {
            w.refresh();
        }
    }

    fn source_text(&self) -> glib::GString {
        self.buffer.text(&self.buffer.start_iter(), &self.buffer.end_iter(), false)
    }

    fn update_status(&self) {
        let words = self.source_text().split_whitespace().filter(|word| word.chars().any(char::is_alphanumeric)).count();
        let unit = if words == 1 { "word" } else { "words" };
        let mut status = format!("{words} {unit}");
        if words > 0 {
            status.push_str(&format!("  ·  {} min read", words.div_ceil(220)));
        }
        if self.buffer.is_modified() {
            status.push_str("  ·  Unsaved");
        } else if self.file.borrow().is_some() {
            status.push_str("  ·  Saved");
        }
        self.status.set_text(&status);
    }

    fn queue_activity(self: &Rc<Self>) {
        self.status.add_css_class("typing");
        let header = self.win.upgrade().and_then(|w| w.win.titlebar());
        if let Some(header) = &header {
            header.add_css_class("typing");
        }
        if let Some(timer) = self.activity.borrow_mut().take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        *self.activity.borrow_mut() = Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(650),
            move || {
                if let Some(header) = header {
                    header.remove_css_class("typing");
                }
                let Some(doc) = weak.upgrade() else { return };
                doc.activity.borrow_mut().take();
                doc.status.remove_css_class("typing");
                doc.update_status();
                if let Some(w) = doc.win.upgrade().filter(|w| w.cur().is_some_and(|d| Rc::ptr_eq(&d, &doc))) {
                    w.rebuild_outline(&doc);
                }
            },
        ));
    }

    fn base_dir(&self) -> Option<PathBuf> {
        self.file.borrow().as_ref()?.parent()?.path()
    }

    fn is_pristine(&self) -> bool {
        self.file.borrow().is_none() && !self.buffer.is_modified() && self.buffer.char_count() == 0
    }

    fn is_view(&self) -> bool {
        self.page.visible_child_name().as_deref() == Some("view")
    }

    fn render_preview(&self) {
        let t0 = std::time::Instant::now();
        let cb = self.link_cb.borrow().clone().unwrap_or_else(|| Rc::new(|_: &str| {}));
        let text = self.buffer.text(&self.buffer.start_iter(), &self.buffer.end_iter(), false);

        // Preserve scroll position across re-renders
        let (top_offset, vadj_val) = if let Some(vadj) = self.preview.vadjustment() {
            let rect = self.preview.visible_rect();
            let (top, _) = self.preview.line_at_y(rect.y());
            (top.offset(), vadj.value())
        } else {
            (0, 0.0)
        };

        let r = render::render(&self.preview, &self.tags, &text, self.base_dir().as_deref(), &cb);
        *self.rendered.borrow_mut() = r;

        let w = if let Some(sw) = self.preview.parent().and_then(|p| p.downcast::<gtk::ScrolledWindow>().ok()) {
            let pz = sw.hadjustment().page_size() as i32;
            let m = ((pz - MAX_WIDTH) / 2).max(24);
            (pz - 2 * m).clamp(50, MAX_WIDTH)
        } else {
            MAX_WIDTH
        };
        self.last_render_width.set(w);

        if vadj_val == 0.0 {
            if let Some(vadj) = self.preview.vadjustment() {
                vadj.set_value(0.0);
            }
        } else if top_offset > 0 {
            Self::scroll_to_offset(&self.preview, top_offset);
        }

        if std::env::var_os("MDITOR_TRACE").is_some() {
            eprintln!("render {} bytes: {:?}", text.len(), t0.elapsed());
        }
        self.stale.set(false);
    }

    fn scroll_to_offset(view: &gtk::TextView, off: i32) {
        if off == 0 {
            if let Some(adj) = view.vadjustment() {
                adj.set_value(0.0);
            }
            return;
        }
        let buf = view.buffer();
        let it = buf.iter_at_offset(off);
        let mark = match buf.mark("sync") {
            Some(m) => {
                buf.move_mark(&m, &it);
                m
            }
            None => buf.create_mark(Some("sync"), &it, false),
        };
        view.scroll_to_mark(&mark, 0.0, true, 0.0, 0.0);
    }

    fn set_mode(&self, view: bool) {
        let showing_view = self.is_view();
        if view && !showing_view {
            let rect = self.edit.visible_rect();
            let (top, _) = self.edit.line_at_y(rect.y());
            let line = top.line() as usize;
            if self.stale.get() {
                self.render_preview();
            }
            self.page.set_visible_child_name("view");
            let off = self.rendered.borrow().offset_for_line(line);
            Self::scroll_to_offset(&self.preview, off);
            self.preview.grab_focus();
        } else if !view && showing_view {
            let rect = self.preview.visible_rect();
            let (top, _) = self.preview.line_at_y(rect.y());
            let line = self.rendered.borrow().line_for_offset(top.offset());
            self.page.set_visible_child_name("edit");
            let it = self.buffer.iter_at_line(line as i32).unwrap_or_else(|| self.buffer.start_iter());
            let cursor = self.buffer.iter_at_offset(self.buffer.cursor_position());
            let rect = self.edit.visible_rect();
            let (previous_top, _) = self.edit.line_at_y(rect.y());
            let (previous_bottom, _) = self.edit.line_at_y(rect.y() + rect.height());
            if previous_top.line() != it.line() || cursor.line() < previous_top.line() || cursor.line() > previous_bottom.line() {
                self.buffer.place_cursor(&it);
            }
            self.edit.grab_focus();
            Self::scroll_to_offset(self.edit.upcast_ref(), it.offset());
        }
        if let Some(w) = self.win.upgrade() {
            w.refresh();
            w.search.clear_feedback();
        }
    }

    fn load(self: &Rc<Self>, file: gio::File) {
        let Some(path) = file.path() else {
            self.error("Only local files are supported.");
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                self.error(&format!("Could not open {}: {e}", path.display()));
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(&text);
        self.buffer.end_irreversible_action();
        self.buffer.set_modified(false);
        *self.file.borrow_mut() = Some(file);
        self.stale.set(true);
        self.buffer.place_cursor(&self.buffer.start_iter());
        self.update_title();
        self.set_mode(true);
        if let Some(w) = self.win.upgrade() {
            w.rebuild_outline(self);
        }
    }

    fn rename(self: &Rc<Self>, anchor: &gtk::Button) {
        let Some(file) = self.file.borrow().clone() else {
            self.save_as(None);
            return;
        };
        if let Some(child) = anchor.last_child().and_downcast::<gtk::Popover>() {
            child.popup();
            return;
        }
        let entry = gtk::Entry::builder().text(self.display_name()).placeholder_text("Filename").build();
        let button = gtk::Button::with_label("Rename");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&entry);
        row.append(&button);
        let popover = gtk::Popover::builder().child(&row).build();
        popover.set_parent(anchor);
        popover.connect_closed(|popover| popover.unparent());
        entry.connect_activate(glib::clone!(#[weak] button, move |_| button.emit_clicked()));
        button.connect_clicked(glib::clone!(#[weak] entry, #[weak] popover, #[weak(rename_to = doc)] self, move |_| {
            let name = entry.text();
            if name == doc.display_name() {
                popover.popdown();
                return;
            }
            if name.trim().is_empty() || name.contains('/') || matches!(name.as_str(), "." | "..") {
                doc.error("Enter a filename without a folder path.");
                return;
            }
            match file.set_display_name(&name, gio::Cancellable::NONE) {
                Ok(renamed) => {
                    *doc.file.borrow_mut() = Some(renamed);
                    doc.update_title();
                    popover.popdown();
                }
                Err(e) => doc.error(&format!("Could not rename document: {e}")),
            }
        }));
        popover.popup();
        entry.grab_focus();
        entry.select_region(0, -1);
    }

    fn export_text(self: &Rc<Self>) {
        let Some(w) = self.win.upgrade() else { return };
        if self.stale.get() {
            self.render_preview();
        }
        let buffer = self.preview.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        let name = PathBuf::from(self.display_name()).with_extension("txt");
        let dialog = gtk::FileDialog::builder()
            .title("Export Plain Text")
            .initial_name(name.to_string_lossy())
            .build();
        let weak = Rc::downgrade(self);
        dialog.save(Some(&w.win), gio::Cancellable::NONE, move |result| {
            let (Ok(file), Some(doc)) = (result, weak.upgrade()) else { return };
            if doc.file.borrow().as_ref().is_some_and(|source| source.equal(&file)) {
                doc.error("Choose another filename for the plain-text export.");
                return;
            }
            if let Err(error) = file.replace_contents(text.as_bytes(), None, false, gio::FileCreateFlags::NONE, gio::Cancellable::NONE) {
                doc.error(&format!("Could not export document: {error}"));
            }
        });
    }

    fn save_as(self: &Rc<Self>, then: Option<Box<dyn FnOnce()>>) {
        let Some(w) = self.win.upgrade() else { return };
        let name = self.display_name();
        let dlg = gtk::FileDialog::builder()
            .title("Save As")
            .initial_name(if name.contains('.') { name } else { format!("{name}.md") })
            .build();
        let d = self.clone();
        dlg.save(Some(&w.win), gio::Cancellable::NONE, move |r| {
            let Ok(f) = r else { return };
            d.write_to(f, then);
        });
    }

    fn save(self: &Rc<Self>, then: Option<Box<dyn FnOnce()>>) {
        let file = self.file.borrow().clone();
        if let Some(file) = file {
            self.write_to(file, then);
        } else {
            self.save_as(then);
        }
    }

    fn write_to(self: &Rc<Self>, file: gio::File, then: Option<Box<dyn FnOnce()>>) {
        let Some(path) = file.path() else {
            self.error("Only local files are supported.");
            return;
        };
        let text = self.buffer.text(&self.buffer.start_iter(), &self.buffer.end_iter(), false);
        let mut tmp = path.clone().into_os_string();
        tmp.push(".mditor-tmp");
        let res = std::fs::write(&tmp, text.as_str()).and_then(|_| std::fs::rename(&tmp, &path));
        match res {
            Ok(()) => {
                if !self.file.borrow().as_ref().is_some_and(|old| old.equal(&file)) {
                    *self.file.borrow_mut() = Some(file);
                    self.stale.set(true);
                }
                self.buffer.set_modified(false);
                self.update_title();
                if let Some(t) = then {
                    t();
                }
            }
            Err(e) => self.error(&format!("Could not save {}: {e}", path.display())),
        }
    }

    fn error(&self, msg: &str) {
        if let Some(w) = self.win.upgrade() {
            w.error(msg);
        }
    }
}

// ------------------------------------------------------------------- app

fn target_window(app: &gtk::Application) -> Rc<Window> {
    let active = app.active_window();
    WINDOWS
        .with(|ws| {
            let ws = ws.borrow();
            ws.iter().find(|w| Some(w.win.upcast_ref::<gtk::Window>()) == active.as_ref()).or(ws.last()).cloned()
        })
        .unwrap_or_else(|| Window::new(app))
}

fn main() -> glib::ExitCode {
    // WM_CLASS (X11) / app_id (Wayland) must equal the .desktop file's name so
    // the taskbar and window switcher show the right icon.
    glib::set_prgname(Some(APP_ID));
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    app.connect_startup(|app| {
        gtk::Window::set_default_icon_name(APP_ID);
        let css = gtk::CssProvider::new();
        css.load_from_data(include_str!("editor.css"));
        if let Some(d) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        for (a, k) in [
            ("win.find", "<Ctrl>f"),
            ("win.replace", "<Ctrl>h"),
            ("win.outline", "<Ctrl><Shift>o"),
            ("win.toggle", "<Ctrl>e"),
            ("win.save", "<Ctrl>s"),
            ("win.save-as", "<Ctrl><Shift>s"),
            ("win.open", "<Ctrl>o"),
            ("win.new-tab", "<Ctrl>t"),
            ("win.close-tab", "<Ctrl>w"),
            ("app.new-window", "<Ctrl>n"),
        ] {
            app.set_accels_for_action(a, &[k]);
        }
        app.set_accels_for_action("app.zoom-in", &["<Ctrl>plus", "<Ctrl>equal", "<Ctrl>KP_Add"]);
        app.set_accels_for_action("app.zoom-out", &["<Ctrl>minus", "<Ctrl>KP_Subtract"]);
        app.set_accels_for_action("app.zoom-reset", &["<Ctrl>0", "<Ctrl>KP_0"]);
        let new = gio::SimpleAction::new("new-window", None);
        new.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| {
                let w = Window::new(&app);
                w.add_doc(None);
                w.win.present();
            }
        ));
        app.add_action(&new);

        let theme = settings::get("theme").unwrap_or_else(|| "system".into());
        let gtk_settings = gtk::Settings::default();
        let default_dark = gtk_settings.as_ref().is_some_and(|s| s.is_gtk_application_prefer_dark_theme());
        let apply_theme = move |theme: &str| {
            if let Some(s) = &gtk_settings {
                s.set_gtk_application_prefer_dark_theme(match theme {
                    "dark" => true,
                    "light" => false,
                    _ => default_dark,
                });
            }
        };
        apply_theme(&theme);
        let action = gio::SimpleAction::new_stateful("theme", Some(glib::VariantTy::STRING), &theme.to_variant());
        action.connect_activate(move |action, parameter| {
            if let Some(theme) = parameter.and_then(glib::Variant::str) {
                apply_theme(theme);
                settings::set("theme", theme);
                action.set_state(&theme.to_variant());
            }
        });
        app.add_action(&action);

        let auto = gio::SimpleAction::new_stateful("auto-update", None, &update::auto_check_enabled().to_variant());
        auto.connect_change_state(|a, v| {
            if let Some(v) = v {
                a.set_state(v);
                update::set_auto_check(v.get::<bool>().unwrap_or(true));
            }
        });
        app.add_action(&auto);
        let check = gio::SimpleAction::new("check-updates", None);
        check.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| check_for_updates(&app, true)
        ));
        app.add_action(&check);
        let offset = settings::get("font_offset").and_then(|v| v.parse().ok()).unwrap_or(0).clamp(FONT_MIN, FONT_MAX);
        if let Some(d) = gdk::Display::default() {
            FONT_CSS.with(|c| gtk::style_context_add_provider_for_display(&d, c, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION));
        }
        FONT_BASE.with(|b| b.set(settings::get("font_base").and_then(|v| v.parse().ok()).filter(|v: &f64| (6.0..=40.0).contains(v))));
        set_font_offset(offset);
        let fd = gio::SimpleAction::new("font-default", None);
        fd.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| show_font_dialog(&app)
        ));
        app.add_action(&fd);
        for (name, delta) in [("zoom-in", Some(1)), ("zoom-out", Some(-1)), ("zoom-reset", None)] {
            let a = gio::SimpleAction::new(name, None);
            a.connect_activate(move |_, _| {
                let cur = FONT_OFFSET.with(Cell::get);
                set_font_offset(delta.map_or(0, |d| cur + d));
            });
            app.add_action(&a);
        }
        let about = gio::SimpleAction::new("about", None);
        about.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| show_about(&app)
        ));
        app.add_action(&about);
    });
    app.connect_activate(|app| {
        let w = target_window(app);
        if w.docs.borrow().is_empty() {
            w.add_doc(None);
        }
        w.win.present();
        startup_update_check(app);
    });
    app.connect_open(|app, files, _| {
        let w = target_window(app);
        for f in files {
            w.add_doc(Some(f.clone()));
        }
        w.win.present();
        startup_update_check(app);
    });
    app.run()
}

fn startup_update_check(app: &gtk::Application) {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) || !update::auto_check_enabled() {
        return;
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        glib::timeout_future_seconds(3).await;
        check_for_updates(&app, false);
    });
}

/// `manual` checks also report "up to date" and errors; automatic ones stay silent.
fn check_for_updates(app: &gtk::Application, manual: bool) {
    let app = app.clone();
    glib::spawn_future_local(async move {
        let outcome = gio::spawn_blocking(update::check).await.unwrap_or_else(|_| update::Outcome::Failed("check failed".into()));
        if std::env::var_os("MDITOR_TRACE").is_some() {
            eprintln!("update check done: {}", match &outcome { update::Outcome::UpToDate => "up to date".to_string(), update::Outcome::Available { version, .. } => format!("available {version}"), update::Outcome::Failed(e) => format!("failed: {e}") });
        }
        let win = target_window(&app).win.clone();
        let dlg = gtk::AlertDialog::builder();
        match outcome {
            update::Outcome::Available { version, url } => {
                let dlg = dlg
                    .message(format!("mditor {version} is available"))
                    .detail(format!("You have {}.", update::CURRENT))
                    .buttons(["Later", "Download"])
                    .cancel_button(0)
                    .default_button(1)
                    .build();
                dlg.choose(Some(&win), gio::Cancellable::NONE, move |r| {
                    if r == Ok(1) {
                        let _ = gio::AppInfo::launch_default_for_uri(&url, gio::AppLaunchContext::NONE);
                    }
                });
            }
            update::Outcome::UpToDate if manual => {
                dlg.message("mditor is up to date").detail(format!("Version {}", update::CURRENT)).build().show(Some(&win));
            }
            update::Outcome::Failed(e) if manual => {
                dlg.message("Could not check for updates").detail(e).build().show(Some(&win));
            }
            _ => {}
        }
    });
}

fn show_about(app: &gtk::Application) {
    gtk::AboutDialog::builder()
        .transient_for(&target_window(app).win)
        .modal(true)
        .program_name("mditor")
        .version(update::CURRENT)
        .comments("Fast, minimal Markdown viewer and editor")
        .logo_icon_name(APP_ID)
        .website(update::REPO_URL)
        .website_label("github.com/uri-travoski/mditor")
        .copyright("© 2026 mditor contributors · GPL-3.0-or-later")
        .build()
        .present();
}

fn system_font_size() -> f64 {
    gtk::Settings::default()
        .and_then(|s| s.gtk_font_name())
        .and_then(|f| f.rsplit(' ').next().and_then(|n| n.parse::<f64>().ok()))
        .unwrap_or(11.0)
}

/// Text size = default size (user's, else the system UI font) + zoom `offset` points,
/// for the editor and preview.
fn set_font_offset(offset: i32) {
    let offset = offset.clamp(FONT_MIN, FONT_MAX);
    FONT_OFFSET.with(|o| o.set(offset));
    settings::set("font_offset", &offset.to_string());
    apply_font();
}

fn apply_font() {
    let base = FONT_BASE.with(Cell::get).unwrap_or_else(system_font_size);
    let size = (base + FONT_OFFSET.with(Cell::get) as f64).max(6.0);
    FONT_CSS.with(|c| c.load_from_data(&format!("textview, textview label {{ font-size: {size}pt; }}")));
    WINDOWS.with(|wins| {
        for w in wins.borrow().iter() {
            for d in w.docs.borrow().iter() {
                if d.is_view() {
                    d.render_preview();
                } else {
                    d.stale.set(true);
                }
            }
        }
    });
}

fn show_font_dialog(app: &gtk::Application) {
    let current = FONT_BASE.with(Cell::get).unwrap_or_else(system_font_size);
    let spin = gtk::SpinButton::with_range(6.0, 40.0, 1.0);
    spin.set_value(current.round());
    spin.connect_value_changed(|s| {
        let v = s.value();
        FONT_BASE.with(|b| b.set(Some(v)));
        settings::set("font_base", &v.to_string());
        apply_font();
    });
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&gtk::Label::new(Some("Default size (pt)")));
    row.append(&spin);
    let system = gtk::Button::with_label("Use System Size");
    system.connect_clicked(glib::clone!(
        #[weak]
        spin,
        move |_| {
            FONT_BASE.with(|b| b.set(None));
            settings::set("font_base", "system");
            apply_font();
            spin.set_value(system_font_size().round());
        }
    ));
    let close = gtk::Button::with_label("Close");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&system);
    buttons.append(&close);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 14);
    body.set_margin_top(18);
    body.set_margin_bottom(18);
    body.set_margin_start(18);
    body.set_margin_end(18);
    body.append(&row);
    body.append(&buttons);
    let dlg = gtk::Window::builder()
        .title("Default Font Size")
        .modal(true)
        .resizable(false)
        .transient_for(&target_window(app).win)
        .child(&body)
        .build();
    close.connect_clicked(glib::clone!(
        #[weak]
        dlg,
        move |_| dlg.close()
    ));
    dlg.present();
}
