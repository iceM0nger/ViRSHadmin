//! Proxmox guest snapshots: take, roll back, delete, change the description.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::App;
use super::pve_devices::{R_CANCEL, confirm, current, dialog, label, switch};
use super::pve_page::run;
use crate::backend::VmState;
use crate::pve::{Guest, Kind};
use crate::pve_guest::{GuestConf, SnapAct, Snap, snap_name_ok};

/// Snapshots as a tree, oldest first: (snapshot, depth).
pub fn tree(c: &GuestConf) -> Vec<(Snap, usize)> {
    let mut out = Vec::new();
    let names: Vec<&str> = c.snaps.iter().map(|s| s.name.as_str()).collect();
    let mut roots: Vec<&Snap> = c.snaps.iter().filter(|s| s.parent.is_empty() || !names.contains(&s.parent.as_str())).collect();
    roots.sort_by_key(|s| s.time);
    fn walk(c: &GuestConf, s: &Snap, depth: usize, out: &mut Vec<(Snap, usize)>) {
        if out.len() > 500 || out.iter().any(|(x, _)| x.name == s.name) {
            return;
        }
        out.push((s.clone(), depth));
        let mut kids: Vec<&Snap> = c.snaps.iter().filter(|k| k.parent == s.name).collect();
        kids.sort_by_key(|k| k.time);
        for k in kids {
            walk(c, k, depth + 1, out);
        }
    }
    for r in roots {
        walk(c, r, 0, &mut out);
    }
    out
}

pub fn when(t: i64) -> String {
    glib::DateTime::from_unix_local(t).and_then(|d| d.format("%Y-%m-%d %H:%M")).map(|g| g.to_string()).unwrap_or_default()
}

/// Run a snapshot action, then read the guest again.
fn act(app: &Rc<App>, g: &Guest, a: SnapAct, busy: String, done: String) {
    let Some(p) = app.pve.borrow().clone() else { return };
    let (g, name) = (g.clone(), label(g));
    app.toast(&format!("{name}: {busy}"));
    let job = app.job();
    run(app, p, move |p| p.guest_snapshot(&g, &a), move |app, r| {
        drop(job);
        match r {
            Ok(_) => app.toast(&format!("{name}: {done}")),
            Err(e) => app.error(&format!("Snapshot of {name}"), &e),
        }
        app.refresh();
        app.pve_page.reload(app);
    });
}

pub fn take(app: &Rc<App>) {
    let Some((g, d)) = current(app) else { return };
    let ct = g.kind == Kind::Ct;
    let running = g.state == VmState::Running;
    let now = glib::DateTime::now_local().and_then(|t| t.format("snap_%Y%m%d_%H%M")).map(|s| s.to_string()).unwrap_or_else(|_| "snap1".into());
    let mut def = now.clone();
    let mut i = 2;
    while d.conf.snaps.iter().any(|s| s.name == def) {
        def = format!("{now}_{i}");
        i += 1;
    }
    let name = adw::EntryRow::builder().title("Name (letters, digits, _)").text(&def).build();
    let desc = adw::EntryRow::builder().title("Description (optional)").build();
    let ram = switch("Include the RAM", "Rolling back then resumes it running, right where it was. Takes longer and needs space for the RAM", false);
    let mut rows: Vec<gtk::Widget> = vec![name.clone().upcast(), desc.clone().upcast()];
    if !ct && running {
        rows.push(ram.clone().upcast());
    }
    let refs: Vec<&gtk::Widget> = rows.iter().collect();
    let body = if ct || !running { "Saves the disks as they are now, so you can go back to this moment." } else { "Saves the disks as they are now; with the RAM it also saves what's running." };
    let dl = dialog(&format!("Take a snapshot of {}", label(&g)), body, &refs, &[R_CANCEL, ("save", "Take", adw::ResponseAppearance::Suggested)]);
    let app2 = app.clone();
    dl.connect_response(None, move |_, r| {
        if r != "save" {
            return;
        }
        let n = name.text().trim().to_string();
        if !snap_name_ok(&n) {
            app2.toast("A snapshot name starts with a letter and has only letters, digits and _ (2 to 40)");
            return;
        }
        if d.conf.snaps.iter().any(|s| s.name == n) {
            app2.toast(&format!("There is already a snapshot called {n}"));
            return;
        }
        let with_ram = !ct && running && ram.is_active();
        act(&app2, &g, SnapAct::Take(n.clone(), desc.text().trim().to_string(), with_ram), format!("taking snapshot {n}…"), format!("snapshot {n} taken"));
    });
    dl.present(Some(&app.window));
}

pub fn rollback(app: &Rc<App>, name: &str) {
    let Some((g, d)) = current(app) else { return };
    let Some(s) = d.conf.snaps.iter().find(|s| s.name == name).cloned() else { return };
    let ct = g.kind == Kind::Ct;
    let start = switch("Start it afterwards", "", g.state == VmState::Running);
    let show_start = !ct && !s.vmstate;
    let rows: Vec<&gtk::Widget> = if show_start { vec![start.upcast_ref()] } else { vec![] };
    let what = if ct { "container" } else { "VM" };
    let mut body = format!("The {what} goes back to {} ({}). Everything changed on its disks since then is lost, unless a newer snapshot has it.", s.name, when(s.time));
    if g.state == VmState::Running {
        body.push_str(&format!(" The running {what} is stopped first."));
    }
    if s.vmstate {
        body.push_str(" This snapshot has the RAM, so it comes back running where it was.");
    }
    let dl = dialog(&format!("Roll {} back to {}?", label(&g), s.name), &body, &rows, &[R_CANCEL, ("save", "Roll back", adw::ResponseAppearance::Destructive)]);
    let app2 = app.clone();
    let n = s.name.clone();
    dl.connect_response(None, move |_, r| {
        if r == "save" {
            act(&app2, &g, SnapAct::Rollback(n.clone(), show_start && start.is_active()), format!("rolling back to {n}…"), format!("rolled back to {n}"));
        }
    });
    dl.present(Some(&app.window));
}

pub fn delete(app: &Rc<App>, name: &str) {
    let Some((g, d)) = current(app) else { return };
    let Some(s) = d.conf.snaps.iter().find(|s| s.name == name).cloned() else { return };
    let n = s.name.clone();
    let g2 = g.clone();
    confirm(
        app,
        &format!("Delete snapshot {n}?"),
        &format!("The snapshot from {} is deleted and can't be rolled back to any more. The {} itself as it is now isn't changed.", when(s.time), if g.kind == Kind::Ct { "container" } else { "VM" }),
        "Delete",
        move |app| act(app, &g2, SnapAct::Delete(n.clone()), format!("deleting snapshot {n}…"), format!("snapshot {n} deleted")),
    );
}

pub fn describe(app: &Rc<App>, name: &str) {
    let Some((g, d)) = current(app) else { return };
    let Some(s) = d.conf.snaps.iter().find(|s| s.name == name).cloned() else { return };
    let desc = adw::EntryRow::builder().title("Description").text(&s.description).build();
    let dl = dialog(&format!("Snapshot {}", s.name), &when(s.time), &[desc.upcast_ref()], &[R_CANCEL, ("save", "Save", adw::ResponseAppearance::Suggested)]);
    let app2 = app.clone();
    dl.connect_response(None, move |_, r| {
        let t = desc.text().trim().to_string();
        if r == "save" && t != s.description {
            act(&app2, &g, SnapAct::Describe(s.name.clone(), t), "saving…".into(), format!("description of {} saved", s.name));
        }
    });
    dl.present(Some(&app.window));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pve_guest::parse_conf;

    #[test]
    fn snapshot_tree() {
        let c = parse_conf("cores: 1\nparent: b\n\n[a]\nsnaptime: 1\n\n[c]\nparent: a\nsnaptime: 3\n\n[b]\nparent: a\nsnaptime: 2\n\n[d]\nparent: b\nsnaptime: 4\n", 1, false);
        let t: Vec<(String, usize)> = tree(&c).into_iter().map(|(s, d)| (s.name, d)).collect();
        assert_eq!(t, vec![("a".into(), 0), ("b".into(), 1), ("d".into(), 2), ("c".into(), 1)]);
    }
}
