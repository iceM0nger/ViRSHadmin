<p align="center">
  <img src="assets/banner.svg" alt="ViRSHadmin — libvirt &amp; KVM virtual machines, without the XML" width="100%">
</p>

<p align="center">
  <a href="https://github.com/iceM0nger/ViRSHadmin/releases/latest"><img src="https://img.shields.io/github/v/release/iceM0nger/ViRSHadmin?color=7c3aed&label=version" alt="latest release"></a>
  <img src="https://img.shields.io/badge/license-MIT-22c55e" alt="license">
  <img src="https://img.shields.io/badge/GTK4-libadwaita-4a86cf" alt="GTK4 + libadwaita">
  <img src="https://img.shields.io/badge/made%20with-Rust-b7410e" alt="Rust">
</p>

# ViRSHadmin

ViRSHadmin is a libvirt VM manager in GTK4 + libadwaita, made so you never have to touch domain XML.
(It's still there in the **XML** tab, for when you want it.) It also has a **web UI**, so you can
manage your VMs from a phone or another PC.

**[Install and update](#install-and-update)** · [Screenshots](#screenshots) · [Features](#features) · [VM commands](#vm-commands) ·
[Proxmox VE](#proxmox-ve) · [Web UI](#web-ui) · [Build from source](#build-arch) ·
[Changelog](CHANGELOG.md)

<p align="center">
  <img src="assets/screenshot-info.png" alt="ViRSHadmin Info tab: live per-core load by CCD, CPU, power, memory, temperatures, network, disks and a card per GPU" width="100%">
  <br><sub>The Info tab: live graphs of the PC it runs on (dark theme)</sub>
</p>

## Screenshots

| | |
|:---:|:---:|
| <img src="assets/screenshot-overview.jpg" alt="Overview tab of a running VM: state, CPU usage, memory, IP address" width="100%"><br><sub>Overview: state, load, memory and IP address</sub> | <img src="assets/screenshot-hardware.jpg" alt="Hardware tab: name, vCPUs, threads per core, CPU model and memory" width="100%"><br><sub>Hardware: CPU and memory without the XML</sub> |
| <img src="assets/screenshot-devices.jpg" alt="Devices tab: disks, CD/DVD, network, passthrough and shared folders" width="100%"><br><sub>Devices: disks, network, passthrough, shared folders</sub> | <img src="assets/screenshot-new-vm.jpg" alt="New virtual machine window: name, operating system, ISO, resources and storage" width="100%"><br><sub>A new VM in one window</sub> |

**Web UI**, in a browser and on a phone:

<p align="center">
  <img src="assets/screenshot-web.jpg" alt="Web UI in a desktop browser" width="54%">
  <img src="assets/screenshot-web-phone-list.jpg" alt="Web UI on a phone: the list of VMs" width="19%">
  <img src="assets/screenshot-web-phone-vm.jpg" alt="Web UI on a phone: one VM with its power buttons" width="19%">
</p>

## Install and update

ViRSHadmin runs on Linux (x86_64). It needs GTK4, libadwaita and libvirt; on Arch / CachyOS:

```bash
pala -S --needed gtk4 libadwaita libvirt virt-viewer polkit
```

### Install

Pick one. Each installs for your user only, into `~/.local` (no sudo), and puts ViRSHadmin in
your app launcher.

**From the latest release** (ready-made, nothing to compile): copy all of this into a terminal.

```bash
cd "$(mktemp -d)"
v=$(curl -fsSL https://api.github.com/repos/iceM0nger/ViRSHadmin/releases/latest | grep -m1 '"tag_name"' | cut -d'"' -f4)
f=virshadmin-${v#v}-x86_64-linux.tar.gz
curl -fsSLO https://github.com/iceM0nger/ViRSHadmin/releases/download/$v/$f
curl -fsSLO https://github.com/iceM0nger/ViRSHadmin/releases/download/$v/$f.sha256
sha256sum -c $f.sha256 && tar xzf $f && cd ${f%.tar.gz} && ./install.sh
```

It finds the newest version, downloads it with its checksum, checks it (`…: OK`) and installs.
Or by hand: download `virshadmin-X.Y.Z-x86_64-linux.tar.gz` from
[Releases](https://github.com/iceM0nger/ViRSHadmin/releases/latest), unpack it and run `./install.sh`
inside.

**From the source** (compiles it, a minute or two):

```bash
git clone https://github.com/iceM0nger/ViRSHadmin.git
cd ViRSHadmin && ./setup.sh
```

**On Arch or FrostLion OS**, install from the [frostlion] repo and update with `pala -Syu`.
<!-- TODO: the [frostlion] repo's address and how to add it, once it's public (beta) -->

Your user needs to be in the `libvirt` group for `qemu:///system`:
`sudo usermod -aG libvirt $USER`, then log out and in.

### Update

**In the app, no terminal needed:** when a new release is out, the glowing **NEW BUILD** mark in
the banner says so, the tray icon blinks and a notification tells you. Click the mark, read what's
new and press **Update now**. It downloads the release, checks its SHA-256 (a damaged download
installs nothing), installs it and restarts ViRSHadmin by itself. Your settings stay, and running
VMs keep running. If a disk job or a form is still open, it waits and shows **Restart ViRSHadmin**.

To look right now: **Check for updates…** in the ≡ menu or the tray menu. It also looks by itself at
every start, and as often as you set in Settings → **Updates** (every 6 or 12 hours, day or week, or
never). With the banner hidden, a yellow **⬆ version** mark above the VM list does the same.

(0.1.32 to 0.1.35 have the simpler version: the **⬆** mark, **Update now**, then **Restart**.)

**From a terminal**, if you prefer:

```bash
virshadmin update --check    # is a newer release out? shows what's new
virshadmin update            # download, check and install it
```

Then quit ViRSHadmin (tray icon → Quit) and start it again.

**From 0.1.31 or older** (no updater yet): run the release commands from
[Install](#install) again, or in your source folder:

```bash
git pull && ./install.sh
```

Quit ViRSHadmin from the tray and start it again. From then on the app updates itself.

**Which way updates which copy:**

| Installed with | Update with |
|---|---|
| `./install.sh` or `./setup.sh` (into `~/.local`) | **NEW BUILD** in the app, or `virshadmin update` |
| a package from the [frostlion] repo | `pala -Syu` (the app only tells you a new version is out) |
| `sudo ./install.sh --system` (into `/usr/local`) | the new release's tarball: `sudo ./install.sh --system` |
| running from a source folder (`cargo run`) | `git pull` |

Your settings (`~/.config/virshadmin/`) and VMs are never touched by an update.
Remove ViRSHadmin with `./install.sh --uninstall`.

## Features
- Connections: local `qemu:///system` / `qemu:///session`, remote hosts over SSH (key-based), any custom URI
- **Live graphs** of this PC on the Info tab: per-core load grouped by CCD (3D V-Cache marked) with temperatures and clocks, CPU, power (watts), memory, network, disks, temperatures, every GPU (NVIDIA via nvidia-smi: load, VRAM, watts, clocks, fan), every monitor (model, modes, refresh range, size), and every network interface with its addresses, the internet-facing one and your public IP marked
- **Cards that open into big views**, Windows Task Manager style. Cards you can click show a small tapping 👆; the view grows over the right side, and ← or Esc goes back:
  - **Cores**: a big graph for every core, numbered and grouped by CCD
  - **GPU**: every engine (3D, Compute, Copy, Video Encode/Decode…), memory, power, temperature, clocks and fan
  - **Network**: receive and send for every interface, with its addresses, link speed, MAC, MTU and totals
  - **Disks**: active time (with response time) and read / write for every disk, its type (NVMe SSD, SSD, HDD, USB, CD/DVD), size and mounts, plus your **network drives** (NAS over NFS, SMB/CIFS, SSHFS…) with their speed, response time, server and free space
- **What's using each disk right now**: in the Disks view, the programs reading and writing each disk or NAS share and the files they're moving, with speed and progress (43% of 600 MiB). **Show all programs** includes programs run by root, through a small read-only helper (see [Disks view](#disks-view))
- **Memory card shows your RAM sticks**: count × size and type (2 × 32 GB DDR5-6000), maker, part number (G.Skill decoded to speed and CL timings), the speed they run at, channels, rank and slots used, with a hint when EXPO/XMP is off
- **Info** tab with everything about the host: board, CPU and its core groups (3D V-Cache CCD on X3D), RAM modules, huge pages, IOMMU/vfio, UEFI/Secure Boot/TPM support, pools and networks, with Copy as text
- **Overview** of each VM in plain words: CPU pinning with the CCD it lands on, memory backing, UEFI/Secure Boot/TPM, Hyper-V options, every disk with its size and cache mode, NICs, passed-through PCI/USB devices by name with the host driver they're on, and the rest of the devices, with Copy as text
- **Stats** for each running VM: live per-vCPU load (and which CCD it runs on), CPU, memory inside the guest and on the host, disk and network rates
- **Before start script** per VM, run as root by libvirt before every start (libvirt hooks, saved with pkexec)
- VM list with live state, CPU % and memory, refreshed every 2 s
- Start, shut down, reboot, pause/resume, reset, force off; console via `virt-viewer`
- **Hardware** as forms: name, title, notes, vCPUs and SMT topology, CPU model (host-passthrough…), memory, boot device and menu, display (SPICE/VNC/none), video card
- **Devices**: add/remove disks (a new qcow2 in a pool or any folder, or an existing image or block device), CD/DVD with ISO insert/eject (live while running), NICs (network, bridge, user-mode), **passthrough** picker for PCI devices (with IOMMU groups) and single USB devices (headset, DVD drive, gamepad…); **network cards** you can open to change the adapter, MAC and a fixed IP; **shared folders** between host and guest (virtiofs)
- **Disk tools** (click a disk on the Devices tab): **Mount** it on this PC in `~/mnt/virtual/<vm>-<disk>` (read-write while the VM is off, read-only while it runs), **Unmount**, **Check** (reads only), **Fix FS**, **Resize** (grows the disk with its last partition and file system), **Partitions** (choose how big each partition is, e.g. more for root and less for home), **Compact**, **Convert** (qcow2 ↔ raw), **Back up** (with progress), **Initialize** (new GPT/MBR partition table) and **Format** (NTFS, ext4, XFS, Btrfs, FAT32), an **Info** card with partitions and used / free space, and a live **read / write graph** of that disk. See [Disk tools](#disk-tools)
- **Snapshots**: take, revert, delete
- **Proxmox VE servers** as a connection (`pve://host`, over SSH): every VM and LXC container in the sidebar with live state, CPU and memory; a page per guest with the same tabs as a local VM (Info, Overview, Hardware, Devices, Snapshots, Stats, Config); **Start, Shut down, Reboot, Pause / Resume, Reset and Force stop**; a **Console** for VMs (SPICE or VNC) and a **Shell** for containers. See [Proxmox VE](#proxmox-ve)
- New VM wizard with Linux/Windows presets (Windows: SATA + e1000e, Hyper-V enlightenments, TPM 2.0, UEFI); save the disk in a storage pool or **any folder**, make an **empty qcow2 disk** with one button, or use a disk you already have
- Delete a VM from the trash button in the list or the VM's menu, optionally with its disk images (a disk another VM uses is kept)
- Light / dark / follow-system theme, saved between runs
- **Web UI** in any browser, running alongside the app or on its own (`virshadmin --web`)
- **Tray icon**: closing the window keeps ViRSHadmin and its web UI running; **Start with the desktop** brings it up at login
- **Settings** (`Ctrl+,`): background opacity, window class for compositor blur, background/tray, and the web UI
- Edits only change the XML elements they touch, so anything custom in your XML stays as it was

## Blur (KDE Better Blur DX)
1. ViRSHadmin → Settings → set **Background opacity** below 100 %.
2. System Settings → Desktop Effects → Better Blur DX → **Force blur** → add the window class:
   - Wayland: `io.github.icem0nger.ViRSHadmin`
   - X11 / XWayland: `virshadmin`

   Settings shows both with copy buttons and marks the one your session uses.

## Before start scripts
Hardware tab → **Before start script**: a script libvirt runs **as root** right before the VM
starts, however it's started (ViRSHadmin, `virsh`, autostart). If it exits non-zero, the VM
doesn't start. It's saved to `/etc/libvirt/hooks/qemu.d/<vm>/prepare/begin/virshadmin.sh`
with pkexec, so you're asked for your password (needs polkit: `pala -S polkit`).

The first save also installs libvirt's hook dispatcher, `/etc/libvirt/hooks/qemu`. libvirt only
picks up a new hook when it starts, so restart it once (running VMs keep running):

```bash
sudo systemctl restart virtqemud
```

(or `libvirtd` if you use the monolithic daemon). If you already use the common
GPU-passthrough hook helper, ViRSHadmin uses it as it is. Any other `qemu` hook is left alone:
ViRSHadmin adds `/etc/libvirt/hooks/qemu.d/virshadmin` next to it instead (libvirt 6.5 and newer
runs every executable file in `qemu.d/` too), so both run. Restart libvirt once after that first save.

Don't call `virsh` from a hook: libvirt waits for the hook to finish, so calling back into it can
hang it. ViRSHadmin warns when a script does. To have the `default` network up, run
`sudo virsh net-autostart default` once instead.

## VM commands
Start and stop VMs from a terminal or a script, without opening the window. They do the same
as the app's buttons, on the connection given with `-c` / `--uri` (else the one the app used
last, else `qemu:///system`):

```bash
virshadmin list                      # every VM with its state, CPUs and memory
virshadmin start frostlion-gpu
virshadmin shutdown frostlion-gpu    # ask the guest (ACPI)
virshadmin reboot frostlion-gpu
virshadmin stop frostlion-gpu        # force off
virshadmin reset frostlion-gpu
virshadmin suspend frostlion-gpu     # pause
virshadmin resume frostlion-gpu
virshadmin -c pve://pve start 140    # Proxmox guests by ID or name
```

Start is refused while one of the VM's disks is mounted on this PC (Devices tab). Starting a VM
that already runs, or stopping one that's off, just says so. The exit code is 0 when it worked
(or there was nothing to do), 1 when it failed and 2 for a typo in the command.

## Proxmox VE
ViRSHadmin can show a Proxmox VE server next to your libvirt hosts. Menu → **Add connection…** →
**Proxmox VE server (SSH)**, then the host: its name, IP or an alias from `~/.ssh/config`. That
makes a `pve://host` connection (`pve://root@10.0.0.2` works too).

It logs in with your SSH key; there are no password prompts. If `ssh root@your-server` doesn't
log you straight in yet:

```bash
ssh-copy-id root@your-server
```

If your key has a passphrase, ViRSHadmin asks for it when it's needed (usually once after every
restart of your PC), unlocks the key and connects. The passphrase goes to your SSH agent only and is
never saved. This needs a running agent: `systemctl --user enable --now ssh-agent`. ViRSHadmin finds
it even when it's started from the menu or autostart.

What you get:
- **Sidebar**: every VM and LXC container, named and marked `VM 100` / `CT 105`, with live state,
  cores, memory and CPU %, refreshed every 2 seconds. Templates are marked and have no power buttons.
- **Delete** a VM or container with the trash button in the list. It has to be shut off; you see which
  disks are erased and which are only let go (whole disks passed through), and type its ID to confirm.
  Backups stay. There is no undo.
- **The same Info tab as this PC, for the server**: the live Cores grid per CCD, Processor, CPU power,
  Memory (with the RAM sticks), Temperatures, Network, Disks and every network interface, read over
  SSH once a second; then the server, motherboard and BIOS, processor, memory, virtualization
  (IOMMU, vfio devices and the VM each one is passed to), **Proxmox storage**, **every disk in the
  server** with SMART health, SSD life left and what uses it (passed through to which VM, LVM group,
  mount point), **every guest's disks** (volume, size, whole disks passed through, cache / backup
  options) and the Proxmox network setup.
- **Guest page with the same tabs as a local VM** and the same header (Start, Shut down, power
  menu, state, Console):
  - **Info**: the server it runs on, live.
  - **Overview**: state, CPU, memory, **IP addresses** (from the guest agent for VMs, from the
    container itself for CTs), then the guest's details: OS type, notes, tags, start at boot,
    vCPUs and CPU type, memory and ballooning, firmware (UEFI / Secure Boot keys), machine, boot
    order, TPM, display, guest agent, disks, network cards and passthrough devices by name.
  - **Hardware**, editable with **Apply / Revert**: name (host name for containers), notes, tags,
    start with the server, sockets and cores, CPU model (host, x86-64-v2-AES … v4, kvm64, qemu64,
    max; extra CPU flags are kept), memory, ballooning, swap (containers), which device to boot
    from, display (std, QXL/SPICE, VirtIO, VirtIO-GL, VMware, serial, none) and the QEMU guest
    agent. Apply first lists every change ("Cores: 4 → 6") and asks. It's saved with `pvesh set`
    together with the config's digest, so if someone changed the guest meanwhile (in the web UI)
    Proxmox refuses, ViRSHadmin reads it again and you check and apply once more. On a running
    guest, what Proxmox can't change live shows in a banner as waiting for a restart. Firmware and
    machine type are shown but fixed; notes with several lines or HTML stay for the web UI.
  - **Devices** (disks, CD/DVD, whole disks passed through, network cards with bridge / VLAN /
    firewall, PCI and USB passthrough), with a pencil on each one and **+** buttons:
    - **CD/DVD**: pick an ISO image from the server's storages, eject (No disc), add a drive or
      remove it.
    - **Disks**: grow them (never shrink), cache, discard, show as SSD, IO thread, include in
      backups; **add** a new disk (bus, storage with its free space, size) or **detach** one. A
      detached disk becomes an "Unused disk" in Proxmox with its data kept; a whole disk passed
      through (`/dev/disk/by-id/…`) is just taken out of the VM.
    - **Containers**: grow the root disk and mount points, add a mount point (storage, size, path
      inside), detach one.
    - **Network cards**: model (VirtIO, E1000, E1000E, RTL8139, vmxnet3), bridge, VLAN tag,
      Proxmox firewall, connected / unplugged, and for containers the IPv4 address (dhcp or
      static) and gateway; add a card (Proxmox picks the MAC) or remove one.
    Everything is saved with the config's digest like the Hardware tab, and removing anything asks
    first. Passthrough devices and deleting "Unused" disks (which destroys their data) stay in the
    web UI.
    Each disk also opens like a local VM's disk, with **disk tools run on the server**:
    - **Info**: format, size, space used on the storage, qcow2 snapshots, backing file and where
      it is (`qemu-img info`). An LVM volume of a guest that's off only exists while it runs, so
      you get its size. **Details** reads the partitions and file systems through a read-only
      `qemu-nbd` that's let go again right after.
    - **Check and repair**: `qemu-img check` for qcow2 images (VM off), with **Repair** after
      asking; for containers `pct fsck` on the root disk or a mount point (container off).
    - **Size**: Grow (the disk dialog), and **Trim** gives the guest's free space back to the
      storage while it runs (`pct fstrim`, or the guest agent's fstrim for VMs).
    - **Copy**: **Move** the disk to another storage and / or format (qcow2, raw, vmdk), live for a
      running VM, keeping or deleting the old copy; **Back up** opens the Backups tab.
    - A live **I/O graph** for each disk of a running VM.
  - **Snapshots** as a tree (newer ones under the one they came from), with "you are here" on
    the one the guest runs from:
    - **Take** (camera button): name, description, and for a running VM optionally **with the
      RAM**, so rolling back resumes it right where it was.
    - **Roll back**: says what's lost and that a running guest is stopped first; for VMs without
      saved RAM you can have it started afterwards.
    - **Delete** (asks first) and **change the description**.
    They're Proxmox tasks (`pvesh create …/snapshot`), and ViRSHadmin waits for them to finish.
  - **Backups**: every backup of the guest on every backup storage (date, size, storage, notes,
    protected), and the scheduled backup jobs that include it:
    - **Back up now**: storage, mode (snapshot keeps it running, suspend, stop), compression
      (ZSTD, GZIP, LZO, none), notes (`{{guestname}}` works) and protect. It's `vzdump`, the same
      as the web UI's Backup now.
    - **Restore**: **as new** (the next free ID, new MAC addresses, left shut off; the original
      stays) or **replace** the guest (only when it's shut off, and asks a second time).
    - **Protect / unprotect** and **delete** (asks first; protected backups can't be deleted).
  - **Stats**: live CPU, memory, network and disk I/O graphs.
  - **Config**: the guest's Proxmox config file.
- **Power**: Start, Shut down, Reboot, Pause / Resume, Reset (VMs) and Force stop. Everything but
  Start and Resume asks first. They're Proxmox tasks (`pvesh create …/status/<action>`), the same as
  the web UI's buttons, so they show up in its task log.

- **Console** (running VMs): opens the VM's screen in `remote-viewer` (`pala -S virt-viewer`).
  VMs with a SPICE display (`vga: qxl`) go through Proxmox's SPICE proxy on port 3128, with a
  one-time ticket. All other VMs (virtio, std, vmware) get VNC tunnelled through your SSH login
  (`qm vncproxy`) with a one-time password that Proxmox expires after 30 seconds. Nothing extra
  needs opening on the server.
- **Shell** (running containers): a root shell inside the container (`pct enter`) in a terminal
  window: `$TERMINAL` if set, else Konsole, GNOME Console, Ptyxis, GNOME Terminal, Xfce Terminal,
  Alacritty, kitty, foot, WezTerm or xterm.

Under the hood it's `pvesh get … --output-format json` over one shared SSH connection. Proxmox
connections work in the desktop window; the built-in web UI doesn't serve them yet. Creating
new guests and backup jobs is still done in the web UI.

## Disks view

Click the **Disks** card on the Info tab. Every disk gets an **active time** and a **read / write**
graph, and every network drive (NFS, SMB/CIFS, SSHFS, rclone…) gets a card with its speed, server,
mount point and free space. NFS shares also show how long each request takes on the server.
SMB speeds need `/proc/fs/cifs/Stats`; other network drives are listed without speeds. A NAS that
stops answering is marked **not answering**, and the app keeps running while it waits.

Under each graph, **Right now** lists the programs moving data on that disk and the files they're
reading or writing, for example `python3 → reading ~/mnt/media/VideO/film.mkv 10.5 MB/s · 41%`.

Without root you only see your own programs. **Show all programs** at the top asks for your
password (pkexec) and starts `virshadmin --io-helper` as root. It only reads `/proc`, can't change
anything, and stops when you close the Disks view. So the password window says why it asks,
install its text once (`./setup.sh` offers it):

```sh
sudo ./install.sh --policy
```

## Disk tools

Click a disk on a VM's **Devices** tab to open its tools. They use libguestfs, which opens the
disk in a tiny helper VM, never in your PC's own kernel:

```sh
pala -S libguestfs guestfs-tools
```

It makes no difference how the VM gets its disk: an image file or host disk given by its path, or a
volume of a **storage pool** (the pool has to be on). Network disks (Ceph, iSCSI by URL…) have no tools.

- **Mount** puts the disk's files in `~/mnt/virtual/<vm>-<disk>` (for example
  `~/mnt/virtual/win_11-vdb`), with **Open folder** for your file manager. It mounts the guest's
  system the way the guest does, or else its biggest file system. It's read-write while the VM is
  off and read-only while it runs. While a disk is mounted here, the VM won't start, so the two
  can't write to it at once.
- **Unmount** when something still uses the disk (a terminal in its folder, an open file): it lists
  those programs, and **Close and Unmount** closes them first, by force if they don't react within
  3 seconds. What isn't saved in them is lost. It ends once the last data is written to the image.
- **Check** reads only: the image file (`qemu-img check`) and every file system on it.
- **Fix FS** repairs the image and its file systems: ext2/3/4, XFS and FAT fully, NTFS the basics
  (then run `chkdsk /f` in Windows). Btrfs is only checked.
- **Resize** makes the disk bigger, then grows its last partition and the file system on it
  (NTFS, ext4, XFS, Btrfs) into the new space. Type the new total size, not the space to add; the size
  it has now finishes a resize that stopped halfway. Only growing: shrinking can lose data. If the last
  partition is Windows Recovery (usual on a Windows system disk), the space is left unallocated and
  you extend C: in Windows' Disk Management. qcow2 images with internal snapshots can't be resized
  until those snapshots are deleted.
- **Partitions** shows every partition with where the guest mounts it (`/`, `/home`…) and lets you
  choose its size: give free space to root, or take some from home. **+ Free** adds all the free
  space to one partition. ViRSHadmin copies everything into a **new disk file** next to the old one
  (`vm.qcow2` → `vm-2.qcow2`), checks it, and points the VM at it. The old disk is only read and
  stays as your way back until you delete it. If another VM uses the same disk, a switch moves that
  one to the new disk too. You need free space on this PC for a second copy. ext2/3/4,
  Btrfs and NTFS can grow and shrink, XFS can only grow, and everything else (boot, swap, encrypted
  or LVM partitions) stays the size it is. The order of the partitions stays the same. Needs
  `pala -S guestfs-tools`, a qcow2 or raw image without internal snapshots, and GPT or plain MBR
  partitions. After resizing NTFS, Windows checks the disk once on its next start.
- **Compact** (`virt-sparsify --in-place`) gives the space the guest has freed back to your PC;
  nothing inside the guest changes. It says how much it saved.
- **Convert** makes a copy in the other format (qcow2 → raw for a little more speed, raw → qcow2
  for snapshots and a file that grows as it fills) next to the old one, and points the VM at it.
  The old file stays until you delete it.
- **Back up** copies the whole disk as a qcow2 file into a folder you pick (your NAS, say), named
  `<vm>-<disk>-<date>.qcow2`, optionally compressed. A progress bar shows how far it is.
- **Initialize** gives the disk a new, empty GPT or MBR partition table.
- **Format** makes one partition over the whole disk with NTFS, ext4, XFS, Btrfs or FAT32, and an
  optional label. NTFS and FAT partitions are marked so Windows sees them.
- **Info**, above the graph: format, disk size and how much it takes on your PC, snapshots and
  backing file. **Details** adds every partition with its file system, label, and used / free space.
- **Disk I/O**: a live read / write graph of that disk while the VM runs.

Everything that changes the disk (Fix FS, Resize, Partitions, Compact, Convert, Initialize, Format) needs the
VM shut off, and so does Back up, so the copy is consistent. On qcow2 disks, Fix FS, Initialize and
Format offer **Take a snapshot first** (on by default), so you can go back on the Snapshots tab. Initialize and Format only unlock once you
type the disk's name (`vdb`). Take a snapshot first if the data matters. Images that belong to root
(`/var/lib/libvirt/images`) need your password (pkexec), and `sudo ./install.sh --policy` makes the
password window say why. Host disks passed to a VM are refused while they're mounted on your PC.

## Tray and starting with the desktop
ViRSHadmin puts an icon in the system tray (KDE Plasma, and most other panels; on GNOME
with the AppIndicator extension). Closing the window then only hides it, so the web UI keeps
running. Click the tray icon to show or hide the window; its menu has **Show ViRSHadmin**,
**Open web UI** and **Quit**. `Ctrl+Q` or ☰ → Quit ends it from the window.

Settings → **Running in the background**:
- **Close to tray**: on by default; off means closing the window quits as before
- **Start with the desktop**: starts ViRSHadmin hidden in the tray when you log in
  (`~/.config/autostart`), so the web UI is there without opening anything

Without a tray (plain GNOME), closing the window quits and `--hidden` shows the window anyway.

## Web UI
While ViRSHadmin is running (window open or in the tray), the same VMs are at **http://127.0.0.1:8090** in any browser:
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

Scripts can call the JSON API with `Authorization: Bearer <password>`.

## Web UI on a server (no desktop)
On a machine without a desktop (a home server, a Proxmox host, over SSH) ViRSHadmin runs as the
web UI only. It does this by itself when it finds no display, or with `--web`:
```bash
virshadmin --web                          # port, network and password from its settings
virshadmin --web --lan --port 9000 --uri qemu:///system
virshadmin --set-password                 # set or remove the password (asks for it)
```
When it listens on the network and has no password yet, it makes one on first start and prints it.

To keep it running from boot, install the system service. It runs as its own `virshadmin` user
(in the `libvirt` group), keeps its settings in `/var/lib/virshadmin`, apart from your desktop
ones, and is locked down with systemd's sandboxing:
```bash
sudo ./install.sh --system
sudo systemctl enable --now virshadmin-web
sudo journalctl -u virshadmin-web          # shows the generated first-start password
sudo -u virshadmin virshadmin --set-password --config /var/lib/virshadmin   # change it
sudo systemctl restart virshadmin-web
```
Then open `http://<server-ip>:8090`. The service file is `data/virshadmin-web.service`; change
`--uri`, `--port` or drop `--lan` there.

Shortcuts: `Ctrl+N` new VM · `Ctrl+,` settings · `F5` refresh · `Alt+1…6` tabs · `Ctrl+Q` quit

## Build (Arch)
```bash
./setup.sh              # checks what's needed, compiles, installs to ~/.local
```

`setup.sh` does it all in one go:

- checks for what it needs and offers to install anything missing with
  `pala -S --needed gtk4 libadwaita libvirt rust pkgconf virt-viewer polkit`
- compiles a release build
- installs to `~/.local`: the binary, the launcher entry and the icon
- offers to install the password-window text (one polkit file, needs sudo)

Run it as yourself, not with sudo; it asks for sudo only for the steps that need it.
Options: `--system` installs to `/usr/local`, `--run` starts the app when done, `--yes` answers yes to everything.
Run it again after `git pull` to update.

Only the install step, from a build you already have:

```sh
./install.sh            # builds if needed, then installs to ~/.local (binary, launcher entry, icon)
```
System-wide instead: `sudo ./install.sh --system` (to `/usr/local`, plus the web UI server service).
For packages: `cargo build --release --locked`, then `DESTDIR="$pkgdir" ./install.sh --prefix /usr`
(files only, nothing started; every release has a `vX.Y.Z` tag to build from).
Remove with `./install.sh --uninstall` (add `--system` for the system-wide copy).
After installing, ViRSHadmin shows up in your app launcher with its own icon, and the taskbar
matches the window to it (`io.github.icem0nger.ViRSHadmin.desktop`).

Just running it: `cargo run --release`
Your user needs to be in the `libvirt` group for `qemu:///system`.

Try it without real VMs: `VIRSHADMIN_URI=test:///default cargo run`

Settings: `~/.config/virshadmin/connections.json`

## Windows (planned)
ViRSHadmin is meant to become the control panel for QEMU on Windows too. Everything that depends
on the operating system sits in `src/platform.rs` (start with the desktop, private settings
file, display detection, password input) and `src/ui/tray.rs` (tray icon), with a placeholder
for Windows in `src/ui/tray_stub.rs`. Start with the desktop already has its Windows version
(the `Run` registry key). Still to do for Windows: the tray icon, running the web UI as a Windows
service, an installer, and a backend that talks to QEMU directly (QMP), for QEMU running on Windows
itself without libvirt. Managing Linux hosts from Windows works through libvirt's Windows client
over `qemu+ssh://`.

## Tests
`cargo test`: XML round-trip tests plus a full create → edit → snapshot → rename → delete run against libvirt's built-in test driver.

## License
MIT, see [LICENSE](LICENSE). Changes are listed in [CHANGELOG.md](CHANGELOG.md).
