//! A network card on the Devices tab: click it to open its adapter model,
//! where it connects, its MAC and a fixed IP (a DHCP reservation in the
//! libvirt network).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::App;
use crate::backend::{NetDhcp, NetInfo};
use crate::domxml::{self, Nic};

const MODELS: [(&str, &str); 4] = [
    ("virtio", "VirtIO (fastest, needs virtio drivers on Windows)"),
    ("e1000e", "Intel e1000e (works on Windows without drivers)"),
    ("e1000", "Intel e1000 (older guests)"),
    ("rtl8139", "Realtek rtl8139 (very old guests)"),
];

fn what(n: &Nic) -> String {
    match n.kind.as_str() {
        "network" => format!("Virtual network “{}”", n.source),
        "bridge" => format!("Bridge {}", n.source),
        "direct" => format!("macvtap on {}", n.source),
        "user" => "User-mode (slirp/passt)".to_string(),
        k => format!("{k} {}", n.source),
    }
}

fn summary(n: &Nic, ip: Option<&str>) -> String {
    let mut s = format!("{} · {}", if n.model.is_empty() { "default" } else { &n.model }, if n.mac.is_empty() { "MAC picked by libvirt" } else { &n.mac });
    if let Some(ip) = ip {
        s.push_str(&format!(" · fixed IP {ip}"));
    }
    s
}

pub(super) fn plain(r: &impl IsA<gtk::Widget>) {
    r.add_css_class("has-ico");
}

pub(super) fn mark_header(w: &gtk::Widget) {
    let mut c = w.first_child();
    while let Some(x) = c {
        if x.is::<adw::ActionRow>() {
            x.add_css_class("has-ico");
            return;
        }
        mark_header(&x);
        c = x.next_sibling();
    }
}

/// Networks with their DHCP setup.
type Nets = Vec<(NetInfo, Option<NetDhcp>)>;

pub fn build(app: &Rc<App>, index: usize, n: &Nic, remove: gtk::Button) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder()
        .title(glib::markup_escape_text(&what(n)).as_str())
        .subtitle(glib::markup_escape_text(&summary(n, None)).as_str())
        .build();
    row.add_prefix(&super::icons::header("network-wired-symbolic"));
    plain(&row);
    // the expander's own header is a row too: keep icons::decorate off it
    mark_header(row.upcast_ref());
    row.add_suffix(&remove);

    // adapter
    let mut models: Vec<(String, String)> = MODELS.iter().map(|(m, l)| (m.to_string(), l.to_string())).collect();
    if !n.model.is_empty() && !models.iter().any(|m| m.0 == n.model) {
        models.push((n.model.clone(), n.model.clone()));
    }
    let labels: Vec<&str> = models.iter().map(|m| m.1.as_str()).collect();
    let model = adw::ComboRow::builder().title("Adapter").model(&gtk::StringList::new(&labels)).build();
    let cur = if n.model.is_empty() { "virtio" } else { &n.model };
    model.set_selected(models.iter().position(|m| m.0 == cur).unwrap_or(0) as u32);
    plain(&model);
    row.add_row(&model);

    // where it connects
    let net_combo = adw::ComboRow::builder().title("Connect to").model(&gtk::StringList::new(&[n.source.as_str()])).build();
    let bridge = adw::EntryRow::builder().title("Host bridge (e.g. br0)").text(&n.source).build();
    plain(&net_combo);
    plain(&bridge);
    match n.kind.as_str() {
        "network" => row.add_row(&net_combo),
        "bridge" => row.add_row(&bridge),
        _ => {
            let r = adw::ActionRow::builder().title("Connect to").subtitle(glib::markup_escape_text(&what(n)).as_str()).build();
            plain(&r);
            row.add_row(&r);
        }
    }

    // MAC
    let mac = adw::EntryRow::builder().title("MAC address (blank = libvirt picks one)").text(&n.mac).build();
    let dice = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("New random MAC").valign(gtk::Align::Center).css_classes(["flat"]).build();
    {
        let mac = mac.clone();
        dice.connect_clicked(move |_| mac.set_text(&domxml::random_mac()));
    }
    mac.add_suffix(&dice);
    plain(&mac);
    row.add_row(&mac);

    // fixed IP (virtual networks only)
    let ip = adw::EntryRow::builder().title("Fixed IP (blank = automatic)").sensitive(false).build();
    plain(&ip);
    if n.kind == "network" {
        row.add_row(&ip);
    }

    let apply = gtk::Button::builder().label("Apply").valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
    let bar = adw::ActionRow::builder().subtitle("Adapter and MAC changes reach a running VM after a full shut down. A fixed IP is used the next time the guest asks for an address.").build();
    bar.add_suffix(&apply);
    plain(&bar);
    row.add_row(&bar);

    let nets: Rc<RefCell<Nets>> = Rc::new(RefCell::new(Vec::new()));
    let show_net = {
        let (nets, ip, net_combo) = (nets.clone(), ip.clone(), net_combo.clone());
        let mac = mac.clone();
        move || {
            let nets = nets.borrow();
            let Some((_, d)) = nets.get(net_combo.selected() as usize) else { return };
            match d {
                Some(d) => {
                    let range = d.range.map(|(a, b)| format!(", automatic {a} – {b}")).unwrap_or_default();
                    ip.set_title(&format!("Fixed IP in {}{range} (blank = automatic)", d.subnet()));
                    ip.set_text(d.fixed_ip(mac.text().trim()).unwrap_or(""));
                    ip.set_sensitive(true);
                }
                None => {
                    ip.set_title("Fixed IP: this network has no DHCP");
                    ip.set_text("");
                    ip.set_sensitive(false);
                }
            }
        }
    };
    if n.kind == "network" {
        let src = n.source.clone();
        let (nets2, net_combo2, row2, n2) = (nets.clone(), net_combo.clone(), row.clone(), n.clone());
        let show = show_net.clone();
        app.run(
            |b| {
                let list = b.networks()?;
                Ok(list.into_iter().map(|i| {
                    let d = b.net_dhcp(&i.name).ok().flatten();
                    (i, d)
                }).collect::<Nets>())
            },
            move |_, r| {
                let Ok(mut list) = r else { return };
                if !list.iter().any(|(i, _)| i.name == src) {
                    // keep a missing network visible rather than an empty box
                    list.insert(0, (NetInfo { name: src.clone(), active: false, bridge: String::new() }, None));
                }
                let names: Vec<String> = list.iter().map(|(i, d)| {
                    let sub = d.as_ref().map(|d| format!(" · {}", d.subnet())).unwrap_or_default();
                    format!("{}{sub}{}", i.name, if i.active { "" } else { " (inactive)" })
                }).collect();
                let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                let pos = list.iter().position(|(i, _)| i.name == src);
                let fixed = pos.and_then(|p| list[p].1.as_ref()).and_then(|d| d.fixed_ip(&n2.mac)).map(str::to_string);
                *nets2.borrow_mut() = list;
                net_combo2.set_model(Some(&gtk::StringList::new(&refs)));
                if let Some(p) = pos {
                    net_combo2.set_selected(p as u32);
                }
                row2.set_subtitle(glib::markup_escape_text(&summary(&n2, fixed.as_deref())).as_str());
                show();
                let show = show.clone();
                net_combo2.connect_selected_notify(move |_| show());
            },
        );
    }

    {
        let app = app.clone();
        let n = n.clone();
        apply.connect_clicked(move |_| {
            let new_model = models[model.selected() as usize].0.clone();
            let mut new_mac = mac.text().trim().to_lowercase();
            if !new_mac.is_empty() && !domxml::valid_mac(&new_mac) {
                return app.toast(&format!("“{new_mac}” isn't a MAC address (like 52:54:00:12:34:56)"));
            }
            let want_ip = ip.text().trim().to_string();
            let (new_src, old_dhcp, new_dhcp) = match n.kind.as_str() {
                "network" => {
                    let nets = nets.borrow();
                    let i = net_combo.selected() as usize;
                    let Some((info, d)) = nets.get(i) else { return app.toast("Still reading the networks, try again in a moment") };
                    let old = nets.iter().find(|(x, _)| x.name == n.source).and_then(|(_, d)| d.clone());
                    (info.name.clone(), old, d.clone())
                }
                "bridge" => (bridge.text().trim().to_string(), None, None),
                _ => (String::new(), None, None),
            };
            if n.kind == "bridge" && new_src.is_empty() {
                return app.toast("Enter the bridge name");
            }
            // a reservation needs a fixed MAC
            if !want_ip.is_empty() && new_mac.is_empty() {
                new_mac = domxml::random_mac();
                mac.set_text(&new_mac);
            }
            if let (false, Some(d)) = (want_ip.is_empty(), &new_dhcp) {
                if let Err(e) = d.check(&want_ip, &new_mac) {
                    return app.toast(&e.to_string());
                }
            }
            let had_ip = old_dhcp.as_ref().and_then(|d| d.fixed_ip(&n.mac)).map(str::to_string);
            let net_moved = n.kind == "network" && new_src != n.source;
            let ip_job = n.kind == "network" && (had_ip.is_some() || !want_ip.is_empty());
            let (old_net, old_mac, src2) = (n.source.clone(), n.mac.clone(), new_src.clone());
            let (mac2, model2) = (new_mac.clone(), new_model.clone());
            let src_opt = if n.kind == "network" || n.kind == "bridge" { Some(new_src) } else { None };
            let save = move |app: &Rc<App>| {
                app.vm.edit(app, "Network card saved", move |r| domxml::set_nic(r, index, &model2, src_opt.as_deref(), &mac2));
            };
            if !ip_job {
                return save(&app);
            }
            let has_dhcp = new_dhcp.is_some();
            app.run(
                move |b| {
                    if net_moved && had_ip.is_some() {
                        b.set_fixed_ip(&old_net, &old_mac, None, None)?;
                    }
                    if has_dhcp {
                        let old = if net_moved || old_mac.is_empty() { None } else { Some(old_mac.as_str()) };
                        b.set_fixed_ip(&src2, &new_mac, old, if want_ip.is_empty() { None } else { Some(want_ip.as_str()) })?;
                    }
                    Ok(())
                },
                move |app, r| match r {
                    Ok(()) => save(app),
                    Err(e) => app.error("Couldn't set the fixed IP", &e),
                },
            );
        });
    }
    row
}
