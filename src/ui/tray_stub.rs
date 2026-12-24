//! Tray placeholder for systems without the Linux tray (StatusNotifierItem).
//! A Windows port fills this in with Shell_NotifyIcon (e.g. the tray-icon
//! crate) and the same menu: Show, Open web UI, Quit. Until then there is
//! no tray, so closing the window quits as usual.

use std::rc::Rc;

use super::App;

pub struct Handle;

pub fn spawn(_app: &Rc<App>, _icon_dir: String) -> Option<Handle> {
    None
}

pub fn set_web(_h: &Handle, _url: Option<String>) {}

pub fn set_offer(_h: &Handle, _offer: Option<String>, _lit: bool) {}

pub fn shutdown(_h: Handle) {}
