use crate::Window;
use gtk::{gdk, prelude::*};
use std::rc::Rc;

const FLAGS: gtk::TextSearchFlags = gtk::TextSearchFlags::CASE_INSENSITIVE
    .union(gtk::TextSearchFlags::VISIBLE_ONLY)
    .union(gtk::TextSearchFlags::TEXT_ONLY);

pub(crate) struct Search {
    pub panel: gtk::Box,
    query: gtk::Entry,
    replacement: gtk::Entry,
    replace_row: gtk::Box,
    feedback: gtk::Label,
    previous: gtk::Button,
    next: gtk::Button,
    close: gtk::Button,
    replace: gtk::Button,
    replace_all: gtk::Button,
}

impl Search {
    pub fn new() -> Self {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 4);
        panel.set_visible(false);
        panel.add_css_class("document-search");

        let query = gtk::Entry::builder()
            .placeholder_text("Find in document")
            .hexpand(true)
            .build();
        let replacement = gtk::Entry::builder()
            .placeholder_text("Replace with")
            .hexpand(true)
            .build();
        let previous = icon("go-up-symbolic", "Previous match (Shift+Enter)");
        let next = icon("go-down-symbolic", "Next match (Enter)");
        let close = icon("window-close-symbolic", "Close search (Esc)");
        let replace = gtk::Button::with_label("Replace");
        let replace_all = gtk::Button::with_label("Replace All");
        let feedback = gtk::Label::new(None);
        feedback.add_css_class("dim-label");

        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        find_row.append(&query);
        find_row.append(&previous);
        find_row.append(&next);
        find_row.append(&feedback);
        find_row.append(&close);
        let replace_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        replace_row.append(&replacement);
        replace_row.append(&replace);
        replace_row.append(&replace_all);
        panel.append(&find_row);
        panel.append(&replace_row);
        Self {
            panel,
            query,
            replacement,
            replace_row,
            feedback,
            previous,
            next,
            close,
            replace,
            replace_all,
        }
    }

    pub fn wire(&self, window: &Rc<Window>) {
        for (button, action) in [
            (&self.previous, Self::previous_match as fn(&Window)),
            (&self.next, Self::next_match),
            (&self.close, Self::close),
            (&self.replace, Self::replace_match),
            (&self.replace_all, Self::replace_all),
        ] {
            let weak = Rc::downgrade(window);
            button.connect_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    action(&window);
                }
            });
        }
        let weak = Rc::downgrade(window);
        self.query.connect_changed(move |_| {
            if let Some(window) = weak.upgrade() {
                Self::find(&window, false, false);
            }
        });
        let weak = Rc::downgrade(window);
        self.replacement.connect_activate(move |_| {
            if let Some(window) = weak.upgrade() {
                Self::replace_match(&window);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(window);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(window) = weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            let search = &window.search;
            if !search.panel.is_visible() {
                return gtk::glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::Escape => Self::close(&window),
                gdk::Key::Return | gdk::Key::KP_Enter
                    if search.query.is_focus()
                        || gtk::prelude::GtkWindowExt::focus(&window.win)
                            .is_some_and(|f| f.is_ancestor(&search.query)) =>
                {
                    Self::find(
                        &window,
                        modifiers.contains(gdk::ModifierType::SHIFT_MASK),
                        true,
                    );
                }
                _ => return gtk::glib::Propagation::Proceed,
            }
            gtk::glib::Propagation::Stop
        });
        window.win.add_controller(keys);
    }

    pub fn open(&self, window: &Window, replace: bool) {
        let Some(doc) = window.cur() else { return };
        let selected = active_view(&doc).buffer();
        let selected = selected
            .selection_bounds()
            .map(|(start, end)| selected.text(&start, &end, false));
        if replace && doc.is_view() {
            doc.set_mode(false);
        }
        self.replace_row.set_visible(replace);
        self.panel.set_visible(true);
        if let Some(text) = selected.filter(|text| !text.contains('\n')) {
            self.query.set_text(&text);
        }
        Self::find(window, false, false);
        self.query.grab_focus();
        self.query.select_region(0, -1);
    }

    pub fn clear_feedback(&self) {
        self.feedback.set_text("");
    }

    fn close(window: &Window) {
        window.search.panel.set_visible(false);
        if let Some(doc) = window.cur() {
            active_view(&doc).grab_focus();
        }
    }

    fn previous_match(window: &Window) {
        Self::find(window, true, true);
    }

    fn next_match(window: &Window) {
        Self::find(window, false, true);
    }

    fn find(window: &Window, backwards: bool, advance: bool) {
        let Some(doc) = window.cur() else { return };
        let search = &window.search;
        let query = search.query.text();
        if query.is_empty() {
            search.clear_feedback();
            return;
        }
        let view = active_view(&doc);
        let buffer = view.buffer();
        let cursor = buffer.iter_at_offset(buffer.cursor_position());
        let (start, end) = buffer.selection_bounds().unwrap_or((cursor, cursor));
        let found = if backwards {
            start
                .backward_search(&query, FLAGS, None)
                .or_else(|| buffer.end_iter().backward_search(&query, FLAGS, None))
        } else {
            let from = if advance { end } else { start };
            from.forward_search(&query, FLAGS, None)
                .or_else(|| buffer.start_iter().forward_search(&query, FLAGS, None))
        };
        if let Some((mut start, end)) = found {
            buffer.select_range(&start, &end);
            view.scroll_to_iter(&mut start, 0.1, false, 0.0, 0.0);
            search.clear_feedback();
        } else {
            if buffer.has_selection() {
                buffer.place_cursor(&start);
            }
            search.feedback.set_text("No matches");
        }
    }

    fn replace_match(window: &Window) {
        let Some(doc) = window.cur() else { return };
        let search = &window.search;
        let query = search.query.text();
        if query.is_empty() {
            return;
        }
        doc.set_mode(false);
        let buffer = &doc.buffer;
        if let Some((mut start, mut end)) = buffer.selection_bounds() {
            if start
                .forward_search(&query, FLAGS, Some(&end))
                .is_some_and(|(a, b)| a == start && b == end)
            {
                buffer.begin_user_action();
                buffer.delete(&mut start, &mut end);
                buffer.insert(&mut start, &search.replacement.text());
                buffer.place_cursor(&start);
                buffer.end_user_action();
            }
        }
        Self::find(window, false, false);
    }

    fn replace_all(window: &Window) {
        let Some(doc) = window.cur() else { return };
        let search = &window.search;
        let query = search.query.text();
        if query.is_empty() {
            return;
        }
        doc.set_mode(false);
        let buffer = &doc.buffer;
        let mut matches = Vec::new();
        let mut cursor = buffer.start_iter();
        while let Some((start, end)) = cursor.forward_search(&query, FLAGS, None) {
            matches.push((start.offset(), end.offset()));
            cursor = end;
        }
        if matches.is_empty() {
            search.feedback.set_text("No matches");
            return;
        }
        let replacement = search.replacement.text();
        buffer.begin_user_action();
        for &(start, end) in matches.iter().rev() {
            let mut start = buffer.iter_at_offset(start);
            buffer.delete(&mut start, &mut buffer.iter_at_offset(end));
            buffer.insert(&mut start, &replacement);
        }
        buffer.end_user_action();
        search
            .feedback
            .set_text(&format!("{} replaced", matches.len()));
    }
}

fn active_view(doc: &crate::Doc) -> &gtk::TextView {
    if doc.is_view() {
        &doc.preview
    } else {
        doc.edit.upcast_ref()
    }
}

fn icon(name: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(name);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(tooltip));
    button
}
