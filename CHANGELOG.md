# Changelog

All notable changes to ViRSHadmin are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.0.3] - 2026-12-11

### Added
- App icon (`data/icons/io.github.icem0nger.ViRSHadmin.svg`), also used for the window and the About dialog; it's built into the binary so it shows even when ViRSHadmin isn't installed
- `.desktop` launcher entry named after the app id, so taskbars on Wayland and X11 match the window to it
- `install.sh`: per-user (`~/.local`) or `--system` install of the binary, launcher entry and icon, plus `--uninstall`
- README banner
- About dialog links to the website and issue tracker

## [0.0.2] - 2026-12-11

### Added
- **Settings** dialog (☰ → Settings, `Ctrl+,`)
- Background opacity slider (30–100 %), applied live and remembered. Only the window's own backgrounds turn see-through; text, cards and dialogs stay solid
- Window blur section that shows the window class to add to KDE's **Better Blur DX** force-blur list, with copy buttons: `io.github.icem0nger.ViRSHadmin` on Wayland, `virshadmin` on X11/XWayland. The one in use is marked
- Theme picker in Settings (the ☰ → Theme menu still works)

### Changed
- The X11 window class is now always `virshadmin`, no matter how the binary is started

## [0.0.1] - 2026-12-11

First release.

### Added
- GTK4 + libadwaita window: connection picker and live VM list (state, CPU %, memory; refreshes every 2 s)
- Connections: local `qemu:///system` and `qemu:///session`, remote hosts over SSH (key-based), custom URIs; saved in `~/.config/virshadmin/connections.json`
- Power controls: start, shut down, reboot, pause/resume, reset, force off; console through `virt-viewer`
- **Overview** tab: state, CPU usage, memory, guest IP (DHCP lease or guest agent), autostart switch, firmware and machine type
- **Hardware** tab with forms instead of XML: name, title, notes, vCPUs, threads per core, CPU model, memory, boot device, boot menu, display (SPICE/VNC/none) and video card
- **Devices** tab: add/remove disks (new qcow2 in a storage pool, or an existing image or block device), CD/DVD drives with ISO insert/eject (live on running VMs), network interfaces (virtual network, bridge, user-mode), and a PCI passthrough picker that shows IOMMU groups
- **Snapshots** tab: take, revert, delete
- **XML** tab as an escape hatch for raw edits
- New VM wizard with Linux and Windows presets (Windows: SATA + e1000e, Hyper-V enlightenments, TPM 2.0, UEFI)
- Delete VM, optionally with its disk images from storage pools
- Light, dark or follow-system theme, remembered between runs
- Keyboard shortcuts: `Ctrl+N` new VM, `F5`/`Ctrl+R` refresh, `Alt+1…5` switch tabs
- Edits change only the XML elements they touch; unknown/custom XML is preserved
- Tests: XML round-trips plus a full create → edit → snapshot → rename → delete run against libvirt's test driver

[0.0.3]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.0.3
[0.0.2]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.0.2
[0.0.1]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.0.1
