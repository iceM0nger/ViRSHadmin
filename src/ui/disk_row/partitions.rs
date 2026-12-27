//! The Partitions window: how big each partition of a VM's disk is. Applying
//! builds a new disk file and points the VM at it; the old one is kept.

use super::*;
use crate::hostinfo::bytes as human;
use crate::partitions::{self as engine, MIB, Part, Table};

const GIB: f64 = (1u64 << 30) as f64;
const COLOURS: [(f64, f64, f64); 6] = [(0.21, 0.52, 0.89), (0.18, 0.76, 0.49), (0.90, 0.38, 0.0), (0.57, 0.25, 0.67), (0.96, 0.76, 0.07), (0.60, 0.42, 0.27)];

fn colour(i: usize) -> (f64, f64, f64) {
    COLOURS[i % COLOURS.len()]
}

pub fn open(ui: &Rc<Ui>) {
    if !need_off(ui, "this makes a new disk from the old one") {
        return;
    }
    if vdisk::mounted(&ui.dir).is_some() {
        return ui.show("Unmount it first.", true);
    }
    if let Some(m) = engine::missing() {
        return ui.show(m, true);
    }
    if !["raw", "qcow2"].contains(&ui.img.format.as_str()) {
        return ui.show("This works on qcow2 and raw disks. Convert this one first.", true);
    }
    if let Some(q) = ui.q.borrow().as_ref().filter(|q| q.snapshots > 0) {
        return ui.show(&format!("This image has {} snapshot(s), and they can't come along to a new disk: delete them on the Snapshots tab first.", q.snapshots), true);
    }
    ui.go(
        Op::Table,
        "Reading partitions… (starts a small helper VM, a few seconds)",
        Some(Box::new(|ui, t| {
            ui.result_row.set_visible(false);
            match t.lines().find_map(|l| l.strip_prefix("@@table ")).and_then(|j| serde_json::from_str::<Table>(j).ok()) {
                Some(t) => {
                    // another VM on the same disk would stay behind on the old one
                    let (path, vm, ui) = (ui.img.path.clone(), ui.vm.clone(), ui.clone());
                    ui.app.clone().run(
                        move |b| b.disk_users(&path, &vm),
                        move |_, r| match r {
                            Ok(others) => window(&ui, t, others),
                            Err(e) => ui.show(&format!("Couldn't check which VMs use this disk: {e:#}"), true),
                        },
                    );
                }
                None => ui.show("Couldn't read the partitions", true),
            }
        })),
    );
}

/// "Partition 3 · /home", or its label or name
fn title(p: &Part) -> String {
    if !p.mount.is_empty() {
        format!("Partition {} · {}", p.num, p.mount)
    } else if !p.label.is_empty() {
        format!("Partition {} · “{}”", p.num, p.label)
    } else if !p.name.is_empty() && p.name != "primary" {
        format!("Partition {} · {}", p.num, p.name)
    } else {
        format!("Partition {}", p.num)
    }
}

fn about(p: &Part) -> String {
    let fs = if p.fs.is_empty() || p.fs == "unknown" { "no known file system" } else { &p.fs };
    let used = p.used.map(|u| format!(" · {} used", human(u))).unwrap_or_default();
    let rule = if !p.can_grow() {
        " · stays as it is".to_string()
    } else if p.min() < p.size {
        format!(" · at least {}", human(p.min()))
    } else {
        " · can only grow".to_string()
    };
    format!("{fs}{used}{rule}")
}

/// GiB with two decimals, rounded down so it never asks for more than there is.
fn gib(b: u64) -> f64 {
    (b as f64 / GIB * 100.0).floor() / 100.0
}

/// A field's size in bytes; untouched means exactly the size it has.
fn field(p: &Part, v: f64) -> u64 {
    if (v - gib(p.size)).abs() < 0.005 { p.size } else { (v * GIB) as u64 / MIB * MIB }
}

fn window(ui: &Rc<Ui>, t: Table, others: Vec<(String, String)>) {
    let t = Rc::new(t);
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_start(18).margin_end(18).margin_top(6).margin_bottom(18).build();

    let sizes: Rc<RefCell<Vec<(u32, u64)>>> = Rc::new(RefCell::new(t.parts.iter().map(|p| (p.num, p.size)).collect()));
    let bar = gtk::DrawingArea::builder().content_height(30).hexpand(true).build();
    {
        let (t, sizes) = (t.clone(), sizes.clone());
        bar.set_draw_func(move |a, cr, w, h| {
            let _ = draw(a, cr, w as f64, h as f64, &t, &sizes.borrow());
        });
    }
    page.append(&bar);
    let left = gtk::Label::builder().xalign(0.0).wrap(true).build();
    page.append(&left);

    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let mut fields: Vec<(usize, adw::SpinRow, gtk::Button)> = Vec::new();
    for (i, p) in t.parts.iter().enumerate() {
        let dot = gtk::DrawingArea::builder().content_width(12).content_height(12).valign(gtk::Align::Center).build();
        dot.set_draw_func(move |_, cr, w, h| {
            let c = colour(i);
            cr.set_source_rgb(c.0, c.1, c.2);
            cr.arc(w as f64 / 2.0, h as f64 / 2.0, 5.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        });
        let (title, about) = (glib::markup_escape_text(&title(p)), glib::markup_escape_text(&about(p)));
        if p.can_grow() {
            let now = gib(p.size);
            let low = ((p.min() as f64 / GIB * 100.0).ceil() / 100.0).min(now);
            let r = adw::SpinRow::with_range(low, gib(t.size).max(now), 1.0);
            r.set_digits(2);
            r.set_value(now);
            r.set_title(&title);
            r.set_subtitle(&about);
            r.add_prefix(&dot);
            let fill = gtk::Button::builder().label("+ Free").tooltip_text("Add all the free space to this partition").valign(gtk::Align::Center).css_classes(["pill", "small"]).build();
            r.add_suffix(&gtk::Label::builder().label("GiB").css_classes(["dim-label"]).build());
            r.add_suffix(&fill);
            list.append(&r);
            fields.push((i, r, fill));
        } else {
            let r = adw::ActionRow::builder().title(title.as_str()).subtitle(about.as_str()).build();
            r.add_prefix(&dot);
            r.add_suffix(&gtk::Label::builder().label(human(p.size)).css_classes(["dim-label"]).build());
            list.append(&r);
        }
    }
    page.append(&list);

    let names = others.iter().map(|o| o.0.as_str()).collect::<Vec<_>>().join(", ");
    let too = adw::SwitchRow::builder()
        .title(glib::markup_escape_text(&format!("Also move {names} to the new disk")).as_str())
        .subtitle("It uses this disk too. If this is off, it stays on the old disk, and the two no longer share their files")
        .active(true)
        .build();
    if !others.is_empty() {
        let l = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
        l.append(&too);
        page.append(&l);
    }

    let raw = ui.img.format == "raw";
    let dest = sibling(&ui.img.path, if raw { "raw" } else { "qcow2" });
    let need = ui.q.borrow().as_ref().map(|q| format!(" It needs about {} of free space on this PC, and more when a partition gets smaller.", human(q.actual_size + 512 * MIB))).unwrap_or_default();
    let note = format!("ViRSHadmin copies everything into a new disk file, {}, and the VM uses that one. Your old disk isn't changed: it stays as your way back until you delete it.{need}", dest.file_name().unwrap_or_default().to_string_lossy());
    page.append(&gtk::Label::builder().label(note).xalign(0.0).wrap(true).css_classes(["caption", "dim-label"]).build());

    let go = gtk::Button::builder().label("Apply").css_classes(["suggested-action"]).sensitive(false).build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let head = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
    head.pack_start(&cancel);
    head.pack_end(&go);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&head);
    view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).child(&page).build()));
    let d = adw::Dialog::builder().title(format!("Partitions on {}", ui.target)).content_width(620).child(&view).build();

    let fields = Rc::new(fields);
    let update = {
        let (t, sizes, bar, left, go) = (t.clone(), sizes.clone(), bar.clone(), left.clone(), go.clone());
        // weak: the fields' own handlers hold this
        let fields: Vec<_> = fields.iter().map(|(i, r, f)| (*i, r.downgrade(), f.downgrade())).collect();
        Rc::new(move || {
            for (i, r, _) in &fields {
                if let Some(r) = r.upgrade() {
                    sizes.borrow_mut()[*i].1 = field(&t.parts[*i], r.value());
                }
            }
            let s = sizes.borrow();
            let free = t.left(&s);
            let changed = t.parts.iter().zip(s.iter()).any(|(p, n)| p.size != n.1);
            let why = t.refuse(&s).filter(|_| changed);
            left.set_label(&match &why {
                Some(w) if free < 0 => format!("Too much: {w}. Make another partition smaller."),
                Some(w) => format!("Not possible: {w}."),
                None if free < 16 * MIB as i64 => "All the space is given out. Make one partition smaller to give its space to another.".into(),
                None => format!("{} free to give out", human(free as u64)),
            });
            if why.is_some() {
                left.add_css_class("error");
            } else {
                left.remove_css_class("error");
            }
            go.set_sensitive(changed && why.is_none());
            for (_, _, fill) in &fields {
                if let Some(f) = fill.upgrade() {
                    f.set_sensitive(free >= 16 * MIB as i64);
                }
            }
            bar.queue_draw();
        })
    };
    for (i, r, fill) in fields.iter() {
        let u = update.clone();
        r.connect_value_notify(move |_| u());
        let (i, r, t, sizes) = (*i, r.downgrade(), t.clone(), sizes.clone());
        fill.connect_clicked(move |_| {
            let to = {
                let s = sizes.borrow();
                s[i].1 as i64 + t.left(&s)
            };
            if let Some(r) = r.upgrade().filter(|_| to > 0) {
                r.set_value(gib(to as u64));
            }
        });
    }
    update();

    let dw = d.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = dw.upgrade() {
            d.close();
        }
    });
    let (dw, ui2) = (d.downgrade(), ui.clone());
    go.connect_clicked(move |_| {
        if let Some(d) = dw.upgrade() {
            d.close();
        }
        let new: Vec<(u32, u64)> = t.parts.iter().zip(sizes.borrow().iter()).filter(|(p, n)| p.size != n.1).map(|(_, n)| *n).collect();
        let (dest, fmt) = (dest.clone(), ui2.img.format.clone());
        let others = if too.is_active() { others.clone() } else { Vec::new() };
        ui2.go(
            Op::Partition { sizes: new, dest: dest.clone() },
            "Building the new disk… (big disks take a while; don't start the VM)",
            Some(Box::new(move |ui, _| {
                let (t, p, f) = (ui.target.clone(), dest.to_string_lossy().to_string(), fmt.clone());
                ui.app.vm.edit(&ui.app, "The disk now has its new partition sizes", move |r| domxml::set_disk_file(r, &t, &p, &f));
                for (vm, target) in others.clone() {
                    let (v, p, f) = (vm.clone(), dest.to_string_lossy().to_string(), fmt.clone());
                    ui.app.run(
                        move |b| b.move_disk(&v, &target, &p, &f),
                        move |app, r| match r {
                            Ok(()) => app.toast(&format!("{vm} uses the new disk too")),
                            Err(e) => app.error(&format!("{vm} is still on the old disk"), &e),
                        },
                    );
                }
            })),
        );
    });
    d.present(Some(&ui.app.window));
}

/// The disk as one bar: each partition in its colour, free space in grey.
fn draw(a: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: f64, h: f64, t: &Table, sizes: &[(u32, u64)]) -> Result<(), gtk::cairo::Error> {
    let sum: u64 = sizes.iter().map(|s| s.1).sum();
    let total = sum.max(t.capacity()).max(1) as f64;
    let r = 6.0;
    cr.new_sub_path();
    cr.arc(w - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(r, h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
    cr.clip();
    let fg = a.color();
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.15);
    cr.paint()?;
    let mut x = 0.0;
    for (i, (_, size)) in sizes.iter().enumerate() {
        let pw = *size as f64 / total * w;
        let c = colour(i);
        cr.set_source_rgb(c.0, c.1, c.2);
        cr.rectangle(x, 0.0, (pw - 2.0).max(1.0), h);
        cr.fill()?;
        x += pw;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_fields_change_nothing() {
        let p = Part { size: 60_129_542_144 + 512 * 7, ..Default::default() };
        assert_eq!(field(&p, gib(p.size)), p.size);
        assert_eq!(field(&p, 40.0), 40 << 30);
        assert_eq!(field(&p, 40.01) % MIB, 0);
    }
}
