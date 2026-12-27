# Changelog

All notable changes to ViRSHadmin are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.9] - 2026-12-27

### Added

- **Partitions** button in the disk tools: choose how big each partition is, for example more for root and less for home, or give one partition all the free space. It shows where the guest mounts each partition and how much is used. ViRSHadmin builds a new disk file with the new sizes, checks it and points the VM at it; the old disk is only read and stays as your way back. If another VM uses the same disk, it can move to the new one too. ext2/3/4, Btrfs and NTFS grow and shrink, XFS only grows. Needs `guestfs-tools`

## [0.2.8] - 2026-12-27

### Fixed

- **Resize stopped with "Unable to satisfy all constraints on the partition"** on GPT disks partitioned by fdisk, systemd-repart and similar tools: the disk had grown, but not its partition. It now ends the partition where every tool allows it

### Changed

- **Resize can finish a resize that stopped halfway:** choose the size the disk has now, and only the partition and its file system grow. If growing them fails, the message says what was done already and what to do next
- The Resize window says to type the new total size, not the space to add

## [0.2.7] - 2026-12-27

### Fixed

- **"Take a snapshot first" with a raw disk in the VM:** libvirt can only take the snapshot when every writable disk is qcow2, so Fix FS, Initialize and Format stopped with a technical error. The switch is now off and greyed out in that case and names the disk ("Not possible: disk sdb is raw…"). The Take snapshot window and the web UI give the same reason, and if a snapshot fails for another reason, the message says how to go on without one
- Hardware and Devices tabs: the notice "The VM is running…" no longer leaves a thin dotted line above the first heading while it slides in

## [0.2.6] - 2026-12-27

### Changed

- **New animated banner** at the top of the window: a floating server cube with moving links to six virtual nodes, and light that drifts across. It pauses while the window is inactive, stands still when animations are turned off in the desktop's settings, and makes room for the text in narrow windows. Settings can still hide the banner

## [0.2.5] - 2026-12-26

### Added

- **Unmount closes what blocks it.** When a terminal, a file manager's terminal panel or any other program still uses a mounted disk ("Device or resource busy"), ViRSHadmin shows which ones, and **Close and Unmount** closes them and unmounts. Programs that ignore being asked are forced to close after 3 seconds

### Changed

- Unmount waits until the last data is written to the image, so the VM can be started right after it

## [0.2.4] - 2026-12-26

### Fixed

- **Disk tools (Mount, Check, Resize, Back up…) were missing for disks from a storage pool.** They now work both ways: for a disk given as a file path and for one given as pool + volume. The disk's row shows the real path and the pool. When a pool is off or doesn't have the disk, it says so and what to do. After **Convert**, the VM uses the new file by its path
- A disk mounted while its VM runs was called "read-write", though it was mounted read-only

## [0.2.3] - 2026-12-25

### Added

- **ViRSHadmin asks for your SSH key's passphrase itself.** After a restart of the PC the SSH agent is empty and logging in to a Proxmox or remote libvirt server failed with "Permission denied". Now a window asks for the passphrase, unlocks the key and connects; no terminal needed. **Unlock SSH key…** on the page opens it again. The passphrase is handed to the SSH agent only and never saved
- **A trash button on every Proxmox VM and container in the list.** It shows which disks are erased and which are only let go (whole disks passed through, folders of the server), and wants the guest's ID typed. Guests that are on or protected are refused, and backups stay

## [0.2.2] - 2026-12-24

### Fixed

- **Choosing where to save a new disk refused a new name** ("The file … could not be found"). The folder button now opens a normal **save as** window: go to a folder, type a name like `FL_OS`, and the disk is saved there as `FL_OS.qcow2`
- **The window hitched every second**: the live numbers (CPU, sensors, disks, network) are now read in the background instead of holding up the window for 25-50 ms
- The glowing NEW BUILD mark and the small tapping hands redraw far less often, which matters most on fast monitors

## [0.2.1] - 2026-12-24

### Added

- **NEW BUILD: updates like in DLSS5-VKLayer Enhanced, no terminal needed.** When a release is out, the glowing **NEW BUILD** mark in the banner says "0.2.1 available", the tray icon blinks with a yellow badge, the taskbar button gets a badge and a desktop notification tells you. Click the mark: what's new, **Check now** and **Update now**, which downloads, checks and installs the release and **restarts ViRSHadmin by itself**. While a disk job, a Proxmox task or an open form is under way it waits, and shows **Restart ViRSHadmin** instead
- **Check for updates…** in the ≡ menu and the tray menu; a click on the version in the banner shows what's new in this build
- Checks every 6 or 12 hours, besides every day and every week

### Changed

- **A new release shows up right after it's out**: ViRSHadmin looks at every start and when its window comes back from the tray (at most once an hour), not only once a day
- With the banner hidden, the yellow **⬆ version** mark above the VM list opens the same panel

## [0.1.35] - 2026-12-24

### Added

- **Choose where a new disk is saved.** New VM and Add storage have **Save to**: any storage pool, or **Other folder…** for any folder on the host. A file already there is never overwritten
- **Create empty disk…** in New VM makes an empty qcow2 file right away (name, size, place) and uses it for the VM
- New VM can **use an existing disk** instead of making one

### Changed

- The New VM window and the other forms are wider, and their lists show the whole text instead of cutting it
- Storage pools that aren't running say "not started" instead of "0 MiB free"; the chosen pool's folder shows under its name

## [0.1.34] - 2026-12-24

### Added

- **A delete button on every VM in the list.** It asks first, showing the VM's full title and name, and can delete the disk images too. Proxmox guests don't have it

### Fixed

- **Everything failed with "client socket is closed" after libvirt restarted**, deleting a VM included, until ViRSHadmin was started again. The window now reconnects by itself, and says once, not on every refresh, when libvirt can't be reached
- **Deleting a VM with its disks skipped disks set up as pool + volume**; they're deleted now
- The VM is now removed before its disks, so a refused delete no longer leaves a VM without its disks, and the message gives libvirt's real reason. A disk another VM also uses is kept

## [0.1.33] - 2026-12-23

### Added

- **Packaged copies leave updates to the package manager.** When pacman installed ViRSHadmin (under `/usr`, owned by a package), the update mark still tells you a new version is out, but says it comes with the system update, `pala -Syu`, instead of offering Update now; `virshadmin update` says the same
- **Packaging**: `DESTDIR="$pkgdir" ./install.sh --prefix /usr` puts the files into a package folder (the web UI service and sysusers file under `/usr/lib`, the license under `/usr/share/licenses`) without starting anything; builds use `cargo build --release --locked`

## [0.1.32] - 2026-12-22

### Added

- **Updates from inside the app.** Once a day (Settings → Updates: every day, every week or never) ViRSHadmin looks for a new release on GitHub. When one is out, a glowing yellow **⬆ 0.1.32** mark shows at the top of the VM list; click it for what's new and **Update now**: it downloads the release, checks its SHA-256, installs it like `./install.sh` and offers **Restart** (running VMs aren't touched). A damaged download installs nothing. From a terminal: `virshadmin update --check` and `virshadmin update`. Works for copies installed in `~/.local`; a system-wide one says to use `sudo ./install.sh --system`

### Fixed

- **A brand-new setup started with the banner, close to tray and the web UI turned off**, although they're meant to be on by default (only an existing settings file got them)

## [0.1.31] - 2026-12-22

### Added

- **VM commands from the terminal**: `virshadmin list`, `start`, `shutdown`, `reboot`, `stop` (force off), `reset`, `suspend` and `resume` NAME, without opening the window — e.g. `virshadmin start frostlion-gpu`. They work on libvirt and Proxmox connections (`-c pve://host start 140`, by ID or name), refuse to start a VM whose disk is mounted on this PC, say "already running" / "already off" instead of failing, and return exit codes for scripts

### Fixed

- **The app crashed when the list of VMs changed while a VM was selected**, e.g. after defining a new VM with virsh or another tool, so new VMs never showed up. It now updates the list and keeps the selection

## [0.1.30] - 2026-12-12

### Added

- **Proxmox guest disks get disk tools**, like a local VM's disks: each disk opens to Info (format, size, space used, qcow2 snapshots, backing file, where it is), Details (partitions and file systems, read through a read-only qemu-nbd), Check and Repair for qcow2 images (VM off) or check & fix for container disks (container off), Grow, Trim (gives free space back to the storage while it runs), Move to another storage or format (live for a running VM), Back up, and a live I/O graph per disk of a running VM

## [0.1.29] - 2026-12-12

### Added

- **Proxmox servers get the real Info tab**: the same live Cores, Processor, Power, Memory, Temperatures, Network, Disks and interface cards as this PC, read over SSH once a second, and the same facts (system, motherboard, BIOS, CPU, RAM sticks, virtualization, vfio devices) plus Proxmox storage, every disk with SMART health, SSD life left and what uses it (passed to which VM, LVM, mounts), every guest's disks with their options, and the network setup
- **Proxmox guests get the same tabs as a local VM**, with the same header: Info (the server), Overview (state, CPU, memory, IP addresses from the guest agent or the container, OS type, notes, CPU type, ballooning, firmware and Secure Boot keys, machine, boot order, TPM, display, agent, disks, network cards, passthrough devices by name), Hardware, Devices and Snapshots, Stats (CPU, memory, network, disk I/O) and Config (the guest's config file)
- **Change Proxmox guest hardware**: the Hardware tab is editable with Apply / Revert — name or host name, notes, tags, start with the server, sockets, cores, CPU model (keeping extra CPU flags), memory, ballooning, swap for containers, boot device, display and the QEMU guest agent. Apply lists every change and asks first; it's saved with the config's digest, so a change made meanwhile in the web UI is never overwritten. Changes waiting for a guest restart show in a banner
- **Change Proxmox guest devices**: swap or eject the ISO in a CD/DVD drive, add or remove drives; grow disks and change their cache, discard, SSD, IO thread and backup options; add a disk on any storage or detach one (it's kept as an "Unused disk"); grow, add and detach container mount points; edit, add and remove network cards (model, bridge, VLAN, firewall, connected, container IP and gateway). Removing anything asks first
- **Proxmox guest snapshots**: take one (optionally with the RAM of a running VM), roll back (optionally starting the VM after), delete, and change its description. The Snapshots tab shows them as a tree with "you are here"
- **Proxmox guest backups**: a Backups tab with every backup of the guest on every backup storage and the backup jobs that include it; back up now (storage, mode, compression, notes, protect), restore as a new guest or over the guest (when it's off, asking twice), protect / unprotect and delete

### Fixed

- **"The server refused every key your SSH agent offered"** was shown when the agent held no keys at all. It now says the agent is empty and to run ssh-add with your key
- **SSH connections failed with keys that have a passphrase** when ViRSHadmin was started from the menu, autostart or the tray, because it didn't know where your SSH agent was. It now finds the agent itself (systemd's ssh-agent, GNOME / KDE keyrings) and sets a passphrase window (ksshaskpass) for libvirt's ssh
- **Clearer "Can't connect" messages:** a refused SSH login says whether no agent is running or the server refused your keys, and what to run; a libvirt connection to a server without libvirt (such as Proxmox) says to add it as a Proxmox VE server instead

## [0.1.28] - 2026-12-12

### Added

- **Proxmox VE support** (first part): add a Proxmox server as a connection (Add connection → Proxmox VE server, or `pve://host`), over SSH with your key. The sidebar lists every VM and LXC container with live state, cores, memory and CPU %; the host page shows the version, nodes and storage; each guest has a page with its details and live CPU, memory and network graphs, and **Start, Shut down, Reboot, Pause / Resume, Reset and Force stop** (asking first, except Start / Resume) as Proxmox tasks
- **Proxmox consoles:** **Console** on a running VM opens its screen in remote-viewer: SPICE through Proxmox's spiceproxy for `qxl` displays, otherwise VNC tunnelled over SSH (`qm vncproxy` with a one-time ticket). **Shell** on a running container opens `pct enter` in your terminal app. Console passwords are written to a file only you can read, which remote-viewer deletes once it's open

### Fixed

- **Before start script couldn't be saved when `/etc/libvirt/hooks/qemu` was your own hook script** (Save stayed greyed out). ViRSHadmin still leaves that script alone, and now adds `/etc/libvirt/hooks/qemu.d/virshadmin` next to it, which libvirt runs as well. Hooks that run `qemu.d/$1/$2/$3` are recognised as compatible too
- Saving a script that calls `virsh` warns that a hook calling back into libvirt can hang it

## [0.1.27] - 2026-12-11

### Added

- **Disk tools on the Devices tab:** click a VM's disk to open its drop-down with **Mount** (on this PC, in `~/mnt/virtual/<vm>-<disk>`, with Open folder; read-write while the VM is off, read-only while it runs), **Unmount**, **Check** (image and every file system, reads only), **Fix FS** (ext2/3/4, XFS, FAT; NTFS basics; Btrfs checked only), **Initialize** (new GPT or MBR table) and **Format** (NTFS, ext4, XFS, Btrfs, FAT32 with a label). Uses libguestfs (`pala -S libguestfs`), so guest disks never touch this PC's kernel. Writing needs the VM off; erasing needs you to type the disk's name. Root-owned images go through pkexec (`virshadmin --disk-tool`), with its own password-window text
- **Resize** in the disk drop-down: grows the disk (`qemu-img resize`), then its last partition and the NTFS, ext4, XFS or Btrfs file system on it. It only grows; it stops at a Windows Recovery partition and tells you to extend C: in Windows, and refuses qcow2 images with internal snapshots and MBR disks past 2 TiB
- **Compact** (`virt-sparsify --in-place`): space the guest freed goes back to this PC, with before / after sizes
- **Convert** qcow2 ↔ raw: a new file next to the old one, and the VM is pointed at it; the old file is kept
- **Back up**: the whole disk as `<vm>-<disk>-<date>.qcow2` in a folder you pick, optionally compressed, with a progress bar (also through the root helper)
- **Info** card above the graph: format, size, room taken on this PC, snapshots, backing file; **Details** lists partitions with file system, label, used and free
- **Take a snapshot first** switch in the Fix FS, Initialize and Format dialogs on qcow2 disks (on by default)
- **Disk I/O graph** at the bottom of every disk's drop-down: that disk's live read and write
- A VM won't start while one of its disks is mounted on this PC

### Fixed

- **Mount said "no file system found" on disks full of data.** `virt-filesystems --long` has an MBR column before Size, so every file system was skipped. Columns are now found by name. The message also no longer tells you to format a disk; it shows libguestfs's real error, with a hint for the usual causes (/dev/kvm access, kernel not readable, image owned by root, image in use)
- **Mount failed with "virt-filesystems: invalid option -- 'b'"** on data disks: that option doesn't exist (sizes are in bytes already), so it's gone
- **Windows disks that weren't fully shut down** (Fast Startup or hibernation) now mount read-only instead of failing, with how to get read-write back. This now works even when libguestfs doesn't say why read-write was refused (it usually doesn't)
- **"something else has the image open" was shown for any bad mount**: the check matched "super*block*". It now only shows for real image locks

## [0.1.26] - 2026-12-11

### Added

- **Disks: who's using each disk right now.** The read / write card of every disk lists the programs moving data on it (name, PID, read and write speed) and the files they're reading or writing, with each file's speed, how far a read has got (43% of 600 MiB) and how much a write has written so far. It only scans while the Disks view is open. Programs run by root (a package update, a root backup) aren't visible without root, so they don't show
- **Network drives in Disks:** every NAS share (NFS, SMB/CIFS, SSHFS, rclone…) gets a card with its read / write speed, response time (NFS), server, export, mount point and free space; files moving on it show under **Right now** like on local disks. The Disks card on the Info tab adds "+ 8 network drives" with their speed. A NAS that stops answering is marked, and free space is asked in the background so the app never hangs on it
- **README** covers every new view: the cards that open (Cores, GPU, Network, Disks), the RAM sticks, Right now, network drives and the root helper
- **Disks → Show all programs:** asks for your password (pkexec) to start a small read-only helper, so programs run by root (system updates, backups, services) show too. It only reads /proc, can't change anything, and stops when you close the Disks view or the app. The line under the Disks header says what the password is for before you're asked
- **`setup.sh`: compile and install in one go.** It checks for what's needed and offers to install anything missing with pala, then compiles, installs to `~/.local` (or `/usr/local` with `--system`), and offers the password-window text. `--run` starts the app when done
- **The password window says why it asks:** a polkit policy (`io.github.icem0nger.ViRSHadmin.policy`) gives the dialog a clear message. `sudo ./install.sh --system` installs it; for the `~/.local` install, run `sudo ./install.sh --policy` once

## [0.1.25] - 2026-12-11

### Added
- **Open a GPU card:** click a graphics card on the Info tab and it grows into a big view like Windows Task Manager's GPU page, with the same back arrow / Esc
  - **Engines:** one big graph each. AMD and Intel show 3D, Compute, Copy, Video Encode/Decode, JPEG… as the apps using the GPU report them; NVIDIA shows 3D / Compute, Memory controller, Video Encode and Video Decode
  - **Memory:** dedicated (VRAM) and shared (system RAM) use
  - **Power** (against its limit), **temperature**, **clocks** (core and memory) and **fan**
  - the card's details underneath: driver, PCI address, link, screens it drives
- **Open the Network card:** a big Receive / Send graph for every interface that's up, with its addresses, link speed, MAC, MTU, bridge and totals; the internet-facing one first
- **Open the Disks card:** like Windows, every disk gets an **active time** graph (with average response time) and a **read / write** graph, plus its type (NVMe SSD, SSD, HDD, USB, CD/DVD), size, where it's mounted and totals since boot
- **Memory card shows your sticks:** count × size and type (e.g. 2 × 32 GB DDR5-6000), the maker (G.Skill, Corsair, Kingston…), the part number with what it means for G.Skill (speed, CL timings, size a stick), the speed they're running at in MT/s and MHz, single/dual channel, rank and which slots are used. If they run slower than rated, it says to turn on EXPO/XMP. Read without root, from what systemd-udev keeps of the firmware's SMBIOS table
- A small 👆 that taps on the cards you can click to open (Cores, every GPU, Network and Disks): it presses, and circles ripple out from the fingertip (tap… tap… tap…). The cursor turns into a pointing hand over them

### Changed
- The opened Cores view's graphs are 4× bigger: 4 per row, with a larger core number and label

## [0.1.24] - 2026-12-11

### Added
- **Open the Cores card:** click anywhere on the Info tab's Cores card and it grows to fill the right side of the window (the VM list stays put). Inside, every CPU has its own 60-second graph with its number on it, plus its load and clock
  - grouped like the card: **CCD 0** and **CCD 1**, each with its cache (3D V-Cache / higher clocks), L3 size, temperature, average load and clock
  - the ← arrow at the top left (or Esc) shrinks it back into the card

## [0.1.23] - 2026-12-11

### Added
- **Network cards open up:** click a card on the Devices tab to change it in place
  - **Adapter:** VirtIO, Intel e1000e, e1000 or Realtek rtl8139
  - **Connect to:** any libvirt network, with its subnet shown; or the bridge name for bridged cards
  - **MAC address:** edit it, or roll a random one in QEMU's 52:54:00 range
  - **Fixed IP:** reserves an address for the card in the network's DHCP. It's checked against the subnet, the gateway and other reservations, and moves along when the MAC or network changes. The card's line shows "fixed IP …"
- **Shared folders** on the Devices tab: share a host folder with the guest over virtiofs, optionally read-only
  - the mount tag follows the folder name; the VM's memory is set to shared, which virtiofs needs
  - warns when virtiofsd isn't installed (`pala -S virtiofsd`)
  - shows how to mount it in Linux and Windows guests

## [0.1.22] - 2026-12-11

### Added
- **USB passthrough picker:** the Devices tab's + now opens "Pass through a host device" with **PCI** and **USB** tabs. USB lists what `lsusb` shows (hubs left out), each with its name, ID, bus/device and speed, filterable. Devices already in the VM are marked "in this VM"
  - added with `startupPolicy='optional'`, so the VM still starts when the device is unplugged
  - when two identical devices are plugged in, the one you picked is pinned by bus/device number
  - listed through libvirt (remote hosts too), or from this PC's `/sys` when libvirt can't

### Changed
- The Passthrough list on the Devices tab shows each device's **name** first, with its address next to it, plus the host driver (PCI) or whether it's plugged in (USB). Names come from this PC, or from the remote host's libvirt

## [0.1.21] - 2026-12-11

### Added
- **Before start script** on the Hardware tab: a shell script that libvirt runs as root right before the VM starts, every time (from ViRSHadmin, virsh or autostart). If it fails, the VM doesn't start. Useful for freeing RAM for huge pages, keeping the host off the VM's cores, and so on; a commented template shows how
  - saved to `/etc/libvirt/hooks/qemu.d/<vm>/prepare/begin/virshadmin.sh`, through pkexec (your password)
  - the first save also installs libvirt's `qemu` hook dispatcher; libvirt only notices it after one restart (`sudo systemctl restart virtqemud` or `libvirtd`; running VMs keep running)
  - an existing dispatcher with the same layout (the common GPU-passthrough helper) is used as it is; a different `qemu` hook is never replaced
  - other scripts already in that folder are listed; they run too, in name order
  - only for VMs on this PC's system libvirt

## [0.1.20] - 2026-12-11

### Changed
- **Coloured icons everywhere:** every row on Info, Overview, Hardware, Devices, Snapshots, Settings and the dialogs, and every graph card, now has a small coloured icon that says what it's about: CPU violet, memory cyan, disks blue, network green, display pink, firmware and boot amber, USB orange, PCI passthrough teal and so on
- The Overview and Stats tabs had icons that don't exist in the icon theme, so they showed none; they now have real ones

## [0.1.10] - 2026-12-11

### Fixed
- GPU cards showed only the PCIe link of the moment, so an idle PCIe 5.0 card read "PCIe 4.0 x16". GPUs slow the link down when idle to save power, so the card now shows both: "PCIe 4.0 x16 now · 5.0 x16 max (slows down when idle)". It also warns when the slot holds the card back (for example a 5.0 card in a 4.0 or x8 slot)

## [0.1.9] - 2026-12-11

### Added
- **Stats tab** with live graphs for the selected VM, updated every second, last 60 seconds:
  - **vCPUs:** a tile per vCPU coloured by load, with the host CPUs they're running on and which CCD that is (3D V-Cache or higher clocks)
  - **Processor:** guest load as a share of its vCPUs and of the whole host, plus how much QEMU's own emulator and I/O threads use
  - **Memory:** what the guest uses inside (with the balloon driver), the QEMU process's memory on the host, and guest disk cache
  - **Disks** read/write and **Network** down/up, summed over all disks and NICs

  Shows "Not running" while the VM is off; the history starts over when it starts again

## [0.1.8] - 2026-12-11

### Added
- **Overview tab: everything about the VM**, in plain words, under the live Status rows, with a copy button for forum posts:
  - **Identity:** guest OS, UUID, why it's in its current state, transient/autostart/saved state, what happens on power-off, reboot and crash
  - **Processor:** vCPUs, topology, CPU model and features (invtsc, nested virtualization), vCPU pinning with the CCD it lands on (3D V-Cache or higher clocks), emulator and I/O thread pinning
  - **Memory:** size, balloon, huge pages, locked memory, memfd/shared backing
  - **Firmware & platform:** UEFI/BIOS, Secure Boot and enrolled keys, NVRAM file, machine type, boot order, TPM, Hyper-V enlightenments, clock and timers
  - **Storage:** every disk with its size and host usage, format, cache/io mode, TRIM and I/O thread; CD/DVD drives; virtiofs shared folders
  - **Network:** each NIC with source, MAC, model and its host-side device
  - **Passthrough:** PCI devices by name with the driver bound on the host right now; USB devices by name, plugged in or not, optional or required
  - **Display & devices:** display, video, sound, input, guest agent channels, Looking Glass memory, watchdog, controllers, guest sleep

## [0.1.7] - 2026-12-11

### Added
- **Live graphs** at the top of the Info tab, for the PC ViRSHadmin runs on. They update every second and show the last 60 seconds:
  - **Cores:** a tile per thread, coloured by load, grouped by CCD with its L3 size, temperature and average clock (the 3D V-Cache CCD is marked)
  - **Processor:** total load, top clock, CPU temperature
  - **Memory:** RAM and swap
  - **Network:** down/up on physical interfaces
  - **Disks:** read/write on whole disks
  - **Temperatures:** CPU, GPU, RAM, NVMe
  - **Graphics:** a card for **every** GPU, NVIDIA included:
    - load and memory charts
    - VRAM (and on an iGPU the shared RAM it uses)
    - watts against the power limit, temperature, core and memory clocks, fan, voltage, power state
    - PCIe link and which screens it drives

    NVIDIA numbers come from `nvidia-smi` (in `nvidia-utils`), read once a second by one long-running helper. A GPU passed through to a VM is listed as such
  - **Monitors:** every connected screen, from its EDID:
    - maker and model, native mode, refresh range, size in inches and cm, colour depth, input, year, serial
    - which GPU and port it's on, and when one screen is on two inputs

    On KDE, `kscreen-doctor` adds the current mode, scale, position, adaptive sync and HDR
  - **Power:** CPU package and core watts from the processor's own meter (RAPL), plus energy used since start. The rest of the PC has no meter, so wall power needs a plug-in one
  - **Network interfaces:** every interface (Ethernet, Wi-Fi, VPN, bridges, VM taps), each with:
    - state, addresses (public ones marked "external"), MAC, link speed, MTU and total traffic
    - a live down/up sparkline
    - the bridge it's plugged into

    The interface with the default route gets an **INTERNET** badge. The **public IP** (looked up from api.ipify.org when Info loads) shows in the card header, with a "NAT" note when the PC sits behind a router

  Remote connections don't show the graphs

- README screenshot; `VIRSHADMIN_SCREENSHOT=out.png` (with `VIRSHADMIN_SCREENSHOT_DELAY=secs`) renders the window to a PNG at 2× and quits, for making screenshots

### Fixed
- **Tray icon missing on KDE Plasma:** the icon is now sent as image data, so the panel doesn't have to find a file, and it's filed as an application. Before this, closing the window could leave ViRSHadmin running with no icon anywhere
- The window remembers its size and whether it was maximized. It's saved shortly after you resize and again when you close or quit, so it's also kept after a logout or crash

## [0.1.6] - 2026-12-11

### Added
- **Info** tab, first in the tab row and also on the page shown when no VM is picked. It covers the host:
  - this PC: OS, kernel, uptime, load, connection, hypervisor and libvirt versions
  - motherboard and BIOS
  - processor: model, cores/threads, clock, core groups by L3 cache (marks the 3D V-Cache CCD on X3D Ryzens), microcode, TSC
  - memory: usable/available, swap, each RAM module, huge pages
  - virtualization: KVM, IOMMU and its groups, vfio-bound devices, VM-related kernel boot options, nested virtualization, UEFI / Secure Boot / TPM / Hyper-V support
  - storage pools and networks

  **Copy** puts it all on the clipboard as text. Remote hosts show what libvirt reports
- **Banner** across the top of the window (logo, name, tagline, version), like the README's. Settings → Appearance → **Show banner** turns it off
- Glowing yellow **NEW BUILD · date time** marker on the banner for the first 4 starts of each new build; it comes back when a newer build runs. Starts that only go to the tray don't count. The build time is stamped at compile time (`build.rs`; `SOURCE_DATE_EPOCH` is respected)

### Changed
- The VM tabs have their own row under the header, so all labels fit; the header shows the VM's name
- `Alt+1…6` for the tabs (Info is `Alt+1`)

## [0.1.5] - 2026-12-11

### Added
- **Tray icon** with Show ViRSHadmin, Open web UI and Quit; a click shows or hides the window. The tooltip shows the web UI address
- **Close to tray**: closing the window keeps ViRSHadmin and its web UI running (on by default, Settings → Running in the background). Without a tray, closing quits as before
- **Start with the desktop**: starts hidden in the tray at login, so the web UI is always there
- `--hidden`, to start in the tray; ☰ → Quit and `Ctrl+Q`. Starting ViRSHadmin again shows the window that's already running
- Web UI on a server:
  - starts by itself when there's no display
  - `--config DIR` keeps its settings apart
  - `--set-password` sets or removes the password from the command line
  - on the network without a password, it makes one on first start and prints it
- System service `virshadmin-web.service` with its own `virshadmin` user (sysusers.d, in the `libvirt` group), its own settings in `/var/lib/virshadmin`, and systemd sandboxing. `sudo ./install.sh --system` installs it
- Groundwork for a Windows port: OS-specific code is in `src/platform.rs`, and the tray has a placeholder for other systems. Start with the desktop already has a Windows version (registry `Run` key)

### Removed
- The per-user `virshadmin-web` service from 0.1.0. The tray and **Start with the desktop** do its job, and `install.sh` removes the old one

## [0.1.0] - 2026-12-11

### Added
- **Web UI**: manage VMs from any browser, on this PC, a phone or another machine. It has:
  - a VM list with live state and CPU %, plus start, shut down, reboot, pause/resume and force off
  - an Overview tab with CPU, memory, IP addresses, firmware and an autostart switch
  - a Hardware tab: title, vCPUs, CPU model, memory, boot device and boot menu
  - a Devices tab listing disks, NICs and PCI passthrough, with CD/DVD insert and eject
  - a Snapshots tab to take, revert and delete snapshots, and a read-only XML tab
  - a connection switcher, light/dark theme and a phone layout
- The web UI starts together with the desktop app (on by default, port 8090, this PC only)
- `virshadmin --web` runs only the web UI, with no window, for servers. A systemd user unit `virshadmin-web.service` is installed by `install.sh`
- Command-line options: `--web`, `--no-web`, `--port`, `--lan`, `--uri`, `--help`, `--version`
- Settings → **Web UI** has:
  - an on/off switch
  - the address, with open and copy buttons
  - the port
  - **Allow other devices**, to listen on the network
  - **Password**: none at first; generate a random one or set your own
- JSON API at `/api/…` for scripts (`Authorization: Bearer <password>`)

### Security
- With a password set, browsers sign in once and get an HttpOnly, SameSite=Strict session cookie. Changing the password or restarting signs every browser out
- State-changing requests must be JSON, so other websites can't trigger them from your browser. Pages are sent with CSP and anti-framing headers
- `~/.config/virshadmin/connections.json` is now readable by you only (it holds the web password)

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

[Unreleased]: https://github.com/iceM0nger/ViRSHadmin/compare/v0.2.9...HEAD
[0.2.9]: https://github.com/iceM0nger/ViRSHadmin/compare/v0.2.8...v0.2.9
[0.2.8]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.8
[0.2.7]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.7
[0.2.6]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.6
[0.2.5]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.5
[0.2.4]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.4
[0.2.3]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.3
[0.2.2]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.2
[0.2.1]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.2.1
[0.1.35]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.35
[0.1.34]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.34
[0.1.33]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.33
[0.1.32]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.32
[0.1.31]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.31
[0.1.30]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.30
[0.1.29]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.29
[0.1.28]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.28
[0.1.27]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.27
[0.1.26]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.26
[0.1.25]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.25
[0.1.24]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.24
[0.1.23]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.23
[0.1.22]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.22
[0.1.21]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.21
[0.1.20]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.20
[0.1.10]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.10
[0.1.9]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.9
[0.1.8]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.8
[0.1.7]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.7
[0.1.6]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.6
[0.1.5]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.5
[0.1.0]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.1.0
[0.0.3]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.0.3
[0.0.2]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.0.2
[0.0.1]: https://github.com/iceM0nger/ViRSHadmin/releases/tag/v0.0.1
