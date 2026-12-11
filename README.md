<p align="center">
  <img src="assets/banner.svg" alt="ViRSHadmin — libvirt &amp; KVM virtual machines, without the XML" width="100%">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-0.1.0-7c3aed" alt="version">
  <img src="https://img.shields.io/badge/license-MIT-22c55e" alt="license">
  <img src="https://img.shields.io/badge/GTK4-libadwaita-4a86cf" alt="GTK4 + libadwaita">
  <img src="https://img.shields.io/badge/made%20with-Rust-b7410e" alt="Rust">
</p>

# ViRSHadmin

ViRSHadmin is a libvirt VM manager in GTK4 + libadwaita, made so you never have to touch domain XML.
(It's still there in the **XML** tab, for when you want it.) It also has a **web UI**, so you can
manage your VMs from a phone or another PC.

## Features
- Connections: local `qemu:///system` / `qemu:///session`, remote hosts over SSH (key-based), any custom URI
- VM list with live state, CPU % and memory, refreshed every 2 s
- Start, shut down, reboot, pause/resume, reset, force off; console via `virt-viewer`
- **Hardware** as forms: name, title, notes, vCPUs and SMT topology, CPU model (host-passthrough…), memory, boot device and menu, display (SPICE/VNC/none), video card
- **Devices**: add/remove disks (a new qcow2 in a pool, or an existing image or block device), CD/DVD with ISO insert/eject (live while running), NICs (network, bridge, user-mode), **PCI passthrough** picker with IOMMU groups
- **Snapshots**: take, revert, delete
- New VM wizard with Linux/Windows presets (Windows: SATA + e1000e, Hyper-V enlightenments, TPM 2.0, UEFI)
- Delete a VM, optionally with its disk images
- Light / dark / follow-system theme, saved between runs
- **Web UI** in any browser, running alongside the app or on its own (`virshadmin --web`)
- **Settings** (`Ctrl+,`): background opacity slider, the window class for compositor blur, and the web UI
- Edits only change the XML elements they touch, so anything custom in your XML stays as it was

## Blur (KDE Better Blur DX)
1. ViRSHadmin → Settings → set **Background opacity** below 100 %.
2. System Settings → Desktop Effects → Better Blur DX → **Force blur** → add the window class:
   - Wayland: `io.github.icem0nger.ViRSHadmin`
   - X11 / XWayland: `virshadmin`

   Settings shows both with copy buttons and marks the one your session uses.

## Web UI
While ViRSHadmin is open, the same VMs are at **http://127.0.0.1:8090** in any browser:
VM list with live CPU, start / shut down / reboot / pause / force off, autostart, hardware
(vCPUs, CPU model, memory, boot), CD/DVD insert/eject, snapshots, and read-only XML.
It follows your light/dark theme and works on phones. Adding or removing devices and
creating VMs stay in the desktop app.

Settings → **Web UI**:
- **Run web UI with the app**: on by default; `virshadmin --no-web` skips it for one run
- **Port** (default 8090) and **Allow other devices**, which listens on your network instead of only this PC
- **Password**: none at first. Press **Generate** for a random one (it's copied to the clipboard), or type your own

Without a password, anyone who can reach the port controls your VMs. That's fine while it only
listens on this PC; set a password before you turn on **Allow other devices**. It's plain HTTP, so
outside your home network use an SSH tunnel (`ssh -L 8090:127.0.0.1:8090 yourhost`) or a TLS
reverse proxy.

**Web UI only** (no window, e.g. on a server):
```bash
virshadmin --web                     # uses the port, network and password from Settings
virshadmin --web --lan --port 9000 --uri qemu:///system
systemctl --user enable --now virshadmin-web   # as a service (install.sh puts the unit in place)
```
Scripts can call the JSON API with `Authorization: Bearer <password>`.

Shortcuts: `Ctrl+N` new VM · `Ctrl+,` settings · `F5` refresh · `Alt+1…5` tabs

## Build (Arch)
```bash
pala -S --needed gtk4 libadwaita libvirt rust pkgconf virt-viewer
./install.sh            # builds, then installs to ~/.local (binary, launcher entry, icon, web service)
```
System-wide instead: `sudo ./install.sh --system` (to `/usr/local`). Remove with `./install.sh --uninstall`.
After installing, ViRSHadmin shows up in your app launcher with its own icon, and the taskbar
matches the window to it (`io.github.icem0nger.ViRSHadmin.desktop`).

Just running it: `cargo run --release`
Your user needs to be in the `libvirt` group for `qemu:///system`.

Try it without real VMs: `VIRSHADMIN_URI=test:///default cargo run`

Settings: `~/.config/virshadmin/connections.json`

## Tests
`cargo test`: XML round-trip tests plus a full create → edit → snapshot → rename → delete run against libvirt's built-in test driver.

## License
MIT, see [LICENSE](LICENSE). Changes are listed in [CHANGELOG.md](CHANGELOG.md).
