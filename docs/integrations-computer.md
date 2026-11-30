# Even Computer

Virtual computers inside Even. The user sees each one in the **Computer** column
like a desktop; every agent can see the screen, click, type and run commands
inside it. Built like the Docker and LLMs integrations: a local engine (QEMU),
a native UI, bridge routes, and `even_computer_*` MCP tools.

## Pieces

| Layer | File |
| --- | --- |
| Backend (QEMU, images, QMP, SSH) | `src-tauri/src/integrations/computers.rs` |
| Templates (images + provisioning) | `src-tauri/src/integrations/computers-templates.json` |
| Bridge routes `/computers/*` | `src-tauri/src/bridge.rs` |
| Agent tools `even_computer_*` | `even-browser/even-browser.mjs`, documented in `even-browser/SKILL.md` |
| Sidebar section + New computer dialog | `src/components/ComputersSection.tsx` |
| Screen column (noVNC) | `src/components/ComputerColumn.tsx` |
| Shared state hook | `src/integrations/computers/useComputers.ts` |
| Catalog entry (`computers`, CLI-gated on `qemu-img`) | `src-tauri/src/integrations/catalog.json` |

## Kinds of computer

| Template | Engine | Screen in the pane | Agent shell (`exec`) |
| --- | --- | --- | --- |
| `kali`, `ubuntu` | QEMU + cloud image + cloud-init | noVNC, follows the pane at physical pixels | SSH, bash |
| `windows` | QEMU + Microsoft's ISO + unattended setup | noVNC (fixed-size UEFI framebuffer) | SSH, PowerShell |
| `android` | Google Android Emulator, Google Play image (Pixel UI) | MJPEG of adb screencap, device frame | `adb shell` |
| `android-aosp` | Same, open-source AOSP image with root | same | `adb shell`, `su 0` |
| `ios` | Apple iOS Simulator (Xcode) + idb | MJPEG from idb, device frame | runs on the Mac with `$UDID` |

Phones also have `even_computer_ui_tree` (iOS accessibility elements, Android
uiautomator XML). Creation is asynchronous: `even_computer_create` returns at
once in phase `preparing` (image downloads), and resumes after an app restart.

## How a computer works

- **Engine**: QEMU from the system (`brew install qemu`, winget, apt). Guest arch
  matches the host so the hypervisor accelerates it: HVF (macOS), KVM (Linux),
  WHPX (Windows), TCG fallback. UEFI firmware comes from QEMU's share dir.
- **Base image**: the distro's cloud image (Kali `genericcloud`, ~230 MB),
  downloaded once, SHA-256 verified, unpacked, converted to qcow2 in
  `~/.even/computers/images/`.
- **Per computer** (`~/.even/computers/<id>/`): a copy-on-write qcow2 overlay,
  UEFI vars, an ed25519 key, and a cloud-init NoCloud seed served as a vvfat drive
  labelled `CIDATA` (user-data, meta-data, and an explicit `network-config`).
- **First boot**: cloud-init creates the user (passwordless sudo, Even's key) and
  runs `/usr/local/sbin/even-provision`, which reports its step in
  `/var/lib/even/phase`: `updating`, `installing-kernel`, `installing-desktop`,
  `finishing`, `ready` (or `failed`). It installs the full kernel (the cloud
  kernel has no GPU driver, so the screen would stay blank), optionally XFCE +
  lightdm autologin, points GRUB at the full kernel, and reboots. Log:
  `/var/log/even-provision.log`.
- **Screen**: QEMU serves VNC on a localhost websocket with a per-boot random
  password; the column renders it with noVNC 1.4 (`core/rfb.js`; 1.5+ ships a
  top-level await that breaks bundling).
- **Fit and sharpness**: the column asks the guest for a resolution equal to the
  pane in physical pixels (CSS size x devicePixelRatio, debounced on resize) via
  VNC SetDesktopSize. QEMU forwards it to virtio-gpu; a udev rule in the guest
  (`90-even-resize.rules` -> `even-resize.service`) applies it with `xrandr`.
  On a Retina display the guest also gets XFCE 2x scaling and the xHiDPI window
  theme (`computers_set_scale`), so it fills the pane at 1:1 pixels.
- **Agents**: QMP `screendump` (PNG) for screenshots, QMP `input-send-event`
  (absolute tablet coordinates, qcodes) for mouse and keyboard, SSH on a
  forwarded localhost port for `exec` and `scp` for `copy`.
- QEMU is daemonized, so computers keep running when Even quits or reloads.

## Gotchas found while building

- Unix socket paths cap at 104 bytes. QMP falls back to the temp dir when the
  home path is long.
- Device PCI addresses must be fixed. UEFI stores its boot entry by PCI path;
  dropping the seed drive after setup used to shift the root disk and strand the
  guest in the UEFI shell. Every device has a pinned `addr=` and the root disk has
  `bootindex=0`.
- Without an explicit `network-config`, cloud-init sometimes generates no network
  at all (the virtio NIC had not enumerated in its first stage): no DHCP, no SSH.
- Purging the running cloud kernel is refused non-interactively, so the script
  sets `GRUB_DEFAULT` to the generic kernel's menu id built from the root fs UUID.
- `xfce4-screensaver` is a hard dependency of `kali-desktop-xfce`, so purging it
  fails silently. Left running, it blanks the screen after ~10 idle minutes (black
  pane, black agent screenshots). It is disabled via system xfconf defaults and a
  hidden autostart entry instead.
- Guest sizes must be multiples of 16. QEMU's VNC server pads its image width up
  to 16 and scales pointer coordinates by the padded width, so a 1058px guest got
  clicks scaled for 1072: a drift growing to ~15px at the right edge, where the
  title-bar close button sits (clicks hit maximize instead).
- Drags need pacing (hold, stepped motion, settle) or xfwm ignores them.

- Windows: Microsoft rejects scripted ISO requests (anti-bot "Sentinel"), so
  Even drives Microsoft's page in its own browser; Microsoft also rate-limits
  repeated link requests. An ISO in ~/Downloads is used in place. Windows on Arm
  has no virtio drivers: NVMe disk, USB CD + unattend stick, usb-net (RNDIS),
  ramfb screen. The installer CD's "press any key" prompt is answered over QMP.
- Microsoft's CDN speed varies per connection: the downloader hands out 8 MB
  pieces from a shared queue to 16 connections.
- Android Emulator: VNC passthrough is refused with its gfxstream renderer, so
  the pane streams adb screencap frames.
- iOS: the first idb HID call after boot waits ~20s for dtuhidd; Even warms it
  up in the background. idb returns before text lands, so Return waits.
- Ubuntu cloud images leave the NIC to systemd-networkd; the desktop applet
  shows it disconnected unless NetworkManager owns it (netplan renderer).

## Not built yet

- Snapshots, bridged networking (NAT only; guest sees host as 10.0.2.2),
  clipboard sync, shared folders.
- The x86_64 path (q35 + OVMF + virtio-vga) is written but only arm64 was tested.
