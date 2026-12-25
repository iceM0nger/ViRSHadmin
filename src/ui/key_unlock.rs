//! "Unlock your SSH key": asked whenever a login fails because the key is
//! locked with a passphrase and the SSH agent doesn't have it (after every
//! restart of the PC).

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::App;
use crate::sshkey;

/// A login over SSH failed: if a locked key is why, offer to unlock it.
pub fn offer(app: &Rc<App>, uri: String) {
    let generation = app.generation.get();
    let app = app.clone();
    glib::spawn_future_local(async move {
        let u = uri.clone();
        let keys = gio::spawn_blocking(move || sshkey::locked(&u)).await.unwrap_or_default();
        if keys.is_empty() || app.generation.get() != generation {
            return;
        }
        let host = sshkey::target(&uri).unwrap_or_default();
        app.host_page.set_icon_name(Some("dialog-password-symbolic"));
        app.host_page.set_title("Your SSH key is locked");
        app.host_page.set_description(Some(&format!(
            "{} needs its passphrase before ViRSHadmin can log in to {host}. That's normal after a restart of this PC.",
            glib::markup_escape_text(&sshkey::short(&keys[0]))
        )));
        *app.locked_keys.borrow_mut() = keys;
        app.unlock_btn.set_visible(true);
        // don't stack on a form that is open: the button is there
        if app.window.visible_dialog().is_none() {
            ask(&app);
        }
    });
}

pub fn ask(app: &Rc<App>) {
    let keys: Vec<PathBuf> = app.locked_keys.borrow().clone();
    if keys.is_empty() {
        return;
    }
    let generation = app.generation.get();
    let d = adw::AlertDialog::new(
        Some("Unlock your SSH key"),
        Some("Type the key's passphrase (not the server's password). The SSH agent remembers it until you log out or restart; ViRSHadmin doesn't save it."),
    );
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let names: Vec<String> = keys.iter().map(|k| sshkey::short(k)).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let which = adw::ComboRow::builder().title("Key").model(&gtk::StringList::new(&names)).visible(keys.len() > 1).build();
    let pass = adw::PasswordEntryRow::builder().title(if keys.len() > 1 { "Passphrase".to_string() } else { format!("Passphrase for {}", names[0]) }).activates_default(true).build();
    list.append(&which);
    list.append(&pass);
    d.set_extra_child(Some(&list));
    d.add_response("cancel", "Not now");
    d.add_response("go", "Unlock");
    d.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("go"));
    d.set_close_response("cancel");
    d.set_response_enabled("go", false);
    {
        let d = d.clone();
        pass.connect_changed(move |p| d.set_response_enabled("go", !p.text().is_empty()));
    }
    let app2 = app.clone();
    let entry = pass.clone();
    d.connect_response(Some("go"), move |_, _| {
        let Some(key) = keys.get(which.selected() as usize).cloned() else { return };
        let text = entry.text().to_string();
        entry.set_text("");
        let app = app2.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || sshkey::unlock(&key, &text)).await.unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
            // moved on to another connection meanwhile
            if app.generation.get() != generation {
                return;
            }
            match r {
                Ok(true) => app.connect_index(app.conn_drop.selected() as usize),
                Ok(false) => {
                    app.toast("Wrong passphrase, try again");
                    ask(&app);
                }
                Err(e) => app.error("Unlocking the key failed", &e),
            }
        });
    });
    d.present(Some(&app.window));
    pass.grab_focus();
}
