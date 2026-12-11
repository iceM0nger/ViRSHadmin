<p align="center">
  <img src="assets/banner.svg" alt="ViRSHadmin — libvirt &amp; KVM virtual machines, without the XML" width="100%">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-0.0.3-7c3aed" alt="version">
  <img src="https://img.shields.io/badge/license-MIT-22c55e" alt="license">
  <img src="https://img.shields.io/badge/GTK4-libadwaita-4a86cf" alt="GTK4 + libadwaita">
  <img src="https://img.shields.io/badge/made%20with-Rust-b7410e" alt="Rust">
</p>

# ViRSHadmin

ViRSHadmin is a libvirt VM manager in GTK4 + libadwaita, made so you never have to touch domain XML.
(It's still there in the **XML** tab, for when you want it.)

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
- **Settings** (`Ctrl+,`): background opacity slider, and the window class for compositor blur

## Blur (KDE Better Blur DX)
1. ViRSHadmin → Settings → set **Background opacity** below 100 %.
2. System Settings → Desktop Effects → Better Blur DX → **Force blur** → add the window class:
   - Wayland: `io.github.icem0nger.ViRSHadmin`
   - X11 / XWayland: `virshadmin`

   Settings shows both with copy buttons and marks the one your session uses.
- Edits only change the XML elements they touch, so anything custom in your XML stays as it was

Shortcuts: `Ctrl+N` new VM · `Ctrl+,` settings · `F5` refresh · `Alt+1…5` tabs

## Build (Arch)
```bash
pala -S --needed gtk4 libadwaita libvirt rust pkgconf virt-viewer
./install.sh            # builds, then installs to ~/.local (binary, launcher entry, icon)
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
