//! Info view: host facts (see `hostinfo.rs`) as libadwaita groups.
//! Used twice: the first tab of a VM, and the page shown when no VM is picked.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::hostinfo::{self, Section};

pub struct InfoView {
    pub root: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    text: RefCell<String>,
    copy_btn: gtk::Button,
    pub refresh_btn: gtk::Button,
}

impl InfoView {
    pub fn new(hint: Option<&str>) -> Rc<Self> {
        let root = adw::PreferencesPage::new();
        let head = adw::PreferencesGroup::builder().title("Host information").build();
        if let Some(h) = hint {
            head.set_description(Some(h));
        }
        let copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text("Copy everything as text (for forum posts and bug reports)")
            .css_classes(["flat"])
            .sensitive(false)
            .build();
        let refresh_btn = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Read again").css_classes(["flat"]).build();
        let suffix = gtk::Box::builder().spacing(4).build();
        suffix.append(&copy_btn);
        suffix.append(&refresh_btn);
        head.set_header_suffix(Some(&suffix));
        root.add(&head);
        let v = Rc::new(InfoView { root, groups: RefCell::default(), text: RefCell::default(), copy_btn, refresh_btn });
        {
            let w = Rc::downgrade(&v);
            v.copy_btn.connect_clicked(move |b| {
                if let Some(v) = w.upgrade() {
                    b.clipboard().set_text(&v.text.borrow());
                    if let Some(o) = b.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                        o.add_toast(adw::Toast::new("Host information copied"));
                    }
                }
            });
        }
        v.set_loading();
        v
    }

    fn clear(&self) {
        for g in self.groups.borrow_mut().drain(..) {
            self.root.remove(&g);
        }
    }

    pub fn set_loading(&self) {
        self.clear();
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title("Reading host information…").build();
        row.add_prefix(&gtk::Spinner::builder().spinning(true).build());
        g.add(&row);
        self.root.add(&g);
        self.groups.borrow_mut().push(g);
        self.copy_btn.set_sensitive(false);
    }

    pub fn set_error(&self, msg: &str) {
        self.clear();
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title("Couldn't read host information").subtitle(glib::markup_escape_text(msg)).build();
        row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        g.add(&row);
        self.root.add(&g);
        self.groups.borrow_mut().push(g);
        self.copy_btn.set_sensitive(false);
    }

    pub fn set(&self, sections: &[Section]) {
        self.clear();
        for s in sections {
            let g = adw::PreferencesGroup::builder().title(glib::markup_escape_text(&s.title)).build();
            for r in &s.rows {
                let mut sub = glib::markup_escape_text(&r.value).to_string();
                if !r.note.is_empty() {
                    sub.push_str(&format!("\n<small>{}</small>", glib::markup_escape_text(&r.note)));
                }
                let row = adw::ActionRow::builder().title(glib::markup_escape_text(&r.label)).subtitle(sub).subtitle_selectable(true).build();
                row.add_css_class("property");
                g.add(&row);
            }
            self.root.add(&g);
            self.groups.borrow_mut().push(g);
        }
        *self.text.borrow_mut() = hostinfo::as_text(sections);
        self.copy_btn.set_sensitive(true);
    }
}
