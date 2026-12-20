# Talos Linux on the Xiaomi Mi 9 Lite (pyxis)

[Talos Linux](https://www.talos.dev) v1.14.7 running bare metal on a Xiaomi Mi 9 Lite (SDM710), booted by the
phone's stock bootloader, with the SDM670 mainline kernel. Display, touch, GPU, the ambient light sensor and USB
Ethernet work, so the phone can be a small Kubernetes node with a screen.

| | Status |
|---|---|
| Boot | Stock ABL (unlocked), `boot` partition; no chainloader |
| Storage | Talos' META/STATE/EPHEMERAL in place of Android's `userdata` and `cust`; the rest of the GPT stays |
| Display | msm DRM, 1080×2340 AMOLED; console kept clear of the notch and rounded corners |
| GPU | Adreno 615, Mesa freedreno (OpenGL ES 3.2) from pods |
| Touch | edt-ft5x06 |
| Ambient light sensor | Through the aDSP sensor core: `hexagonrpcd` at boot, libssc (`ssccli`) from pods |
| Network | USB Ethernet dongle in USB host mode, charging through the dongle's power passthrough |
| Debug | USB console + RNDIS network over the PC cable (device mode) |
| gVisor | `runsc` handler (systrap), from the Talos extension, in the rootfs |
| btrfs | The kernel's module, plus `mkfs.btrfs` and `btrfs` from the Talos extension, for btrfs user volumes |
| Wi-Fi | No: ath10k hard-powers-off the phone on this kernel, so it is blacklisted |
| Audio, camera, modem | Untested |

## How it boots

```mermaid
flowchart LR
  abl["stock ABL<br/>boot partition"] --> k["kernel + pyxis-abl.dtb<br/>+ wrapper initramfs"]
  k --> init["initramfs/init<br/>USB console/RNDIS, rootfs from rawdump"]
  init --> talos["Talos init → machined<br/>(rootfs.sqsh)"]
  init -. background .-> bg["USB role watcher<br/>hexagonrpcd"]
```

- **DTB** (`dtb/mkabl.py`): ABL picks the DTB by `qcom,msm-id`/`board-id` and applies the stock `dtbo` overlay to
  it. The generator fixes the upstream msm-id typo, matches the stock board-id, and gives the stock overlay's 153
  labels a disabled dummy subtree to land in. It also caps the battery charge: the charger holds it at 3.85 V, a
  storage level (about half charged), instead of 4.40 V, for a battery that stays plugged in.
- **Initramfs**: ABL can't load the full Talos initramfs, so `boot` holds a small one: Talos' own `/init`, kmod,
  busybox and the kernel modules. `initramfs/init` brings up the USB gadget (serial console + RNDIS), copies the
  Talos rootfs from the `rawdump` partition (128 MiB, unused by Android) and execs Talos.
- **USB roles**: the port starts in device mode. A host on the USB link is a PC answering on 10.0.0.1, or usb0's
  default gateway answering: a host that bridges usb0 into its LAN (say, a router), with the machine config
  giving usb0 the LAN address. If no host answers within 30 s, or it stops answering for 5 s, init switches the
  port to host mode so a USB Ethernet dongle enumerates. A reboot returns to device mode.
- **Light sensor**: the aDSP sensor domain reads its registry through `hexagonrpcd`; its watchdog kills the aDSP
  if nobody serves it within ~40 s of boot, so init starts it (from an Alpine root in the rootfs) as soon as the
  FastRPC node appears.

## Kernel

`sdm670-mainline` (`sdm670-v7.3.7`, what nura ships) with nura's config (`kernel/config-base`)
plus `kernel/pyxis-talos.config`:

- Talos and kubelet expectations: XFS quotas (EPHEMERAL), built-in bridge netfilter and userfaultfd sysctls,
  the netfilter/IPVS/qdisc set of Talos' own kernel;
- Cilium: tc BPF classifier/actions and ingress qdisc;
- display: refgen regulator and panel driver built in (as modules they loaded too late for the DSI handover),
  Terminus 16×32 console font;
- modules uncompressed: Talos loads `machine.kernel.modules` with `finit_module(2)` and no flags, which fails on
  a compressed module (ENOEXEC); the rootfs and initramfs are compressed as a whole.

`kernel/patches/0001-drm-fbdev-console-margins.patch` adds `drm.fbdev_margin_top`/`drm.fbdev_margin_bottom`:
the fbdev console framebuffer is shortened by both and placed between them.

## Talos

Patches to `machined` (`talos/patches`); the first three are upstream bugs:

- go-blockdevice fails the whole disk's probe when a partition is smaller than its minimum probe size; the stock
  GPT has an 8 KiB `switch` partition, so Talos never saw `sda`.
- devsettle treats every `/sys/module` entry as a module directory; with `CONFIG_MODULE_DECOMPRESS` there is a
  plain file `compression`, and the ENOTDIR aborts disk settling.
- With no GRUB or systemd-boot to kexec into, every reboot failed its shutdown sequence.
- The phone has no SMBIOS, so Talos had no `SystemInformation`, which disk encryption with KMS or nodeID needs.
  An empty table stands in; the UUID comes from META: `talosctl meta write 0xf <uuid>` once per phone.

The kubelet's `protectKernelDefaults` wants `kernel.panic_on_oops=1` and `kernel.panic=10`, which Talos' kernel
has built in; `cluster/pyxis.patch.yaml` sets them as sysctls.

System extensions can't be added at install time here, so the rootfs carries two baked in, from the extensions
that `ghcr.io/siderolabs/extensions:<Talos version>` lists:
- gVisor (`siderolabs/gvisor`). Pods select it with a `RuntimeClass` whose handler is `runsc`. Only the default
  (systrap) platform: the phone has no `/dev/kvm`, so there is no `runsc-kvm` handler.
- btrfs-progs (`siderolabs/btrfs`): only `mkfs.btrfs` and `btrfs`, which Talos runs to format and grow btrfs
  volumes. The module is this kernel's own; load it with `machine.kernel.modules: [{name: btrfs}]`.

Their binaries are stripped to fit `rawdump` (about 5 MiB is left; the build fails when the rootfs outgrows it).

## Build

Needs clang/lld/llvm-strip (LLVM 23), make, flex, bison, perl, Go (any; `GOTOOLCHAIN` fetches the pinned one), docker with
arm64 emulation (binfmt), dtc, python3, zstd, cpio, squashfs-tools, curl and git.
The kernel build uses ccache when it is installed (keep `BUILD_DIR` at the same path: with debug info ccache
hashes the build directory, so a fresh full build takes ~3 minutes instead of ~15); `LLVM=-23` selects versioned LLVM binaries (`clang-23`, ...).
GitHub Actions builds every push (artifacts) and attaches the images to releases for `v*` tags.

    ./build.sh                     # all stages; BUILD_DIR=... to build elsewhere (default ./build)
    ./build.sh kernel dtb initramfs image

Outputs: `out/boot.img` (for `boot`) and `out/rootfs.sqsh` (for `rawdump`). Inputs are pinned in `versions.env`.

## Install

> [!WARNING]
> `sda` also holds partitions the bootloader needs (`devinfo`, `imagefv`, `misc`, `frp`, `keystore`,
> `recovery`, ...). Never let Talos install to the whole disk, and never run `talosctl upgrade`: the installer
> would rewrite `sda`. Xiaomi's EDL is authorization-locked, so a phone that can't reach fastboot is lost.
> Back up the GPT and every partition first.

1. Unlock the bootloader. Disable AVB verification with the stock `vbmeta`:
   `fastboot --disable-verity --disable-verification flash vbmeta vbmeta.img`.
2. Repartition `sda` from Android/recovery (`sgdisk`, 4 KiB sectors): Talos finds its partitions by label.

   | # | Was | Now | Size |
   |---|---|---|---|
   | 30 | `cust` | `STATE` (zeroed) | 1 GiB |
   | 31 | `userdata` | `META` (zeroed) | exactly 1 MiB |
   | 32 | — | `EPHEMERAL` (start zeroed) | the rest of `userdata` |

   For example: `sgdisk -c 30:STATE -d 31 -n 31:1786368:+256 -c 31:META -n 32:1786624:0 -c 32:EPHEMERAL /dev/block/sda`
   (sectors from this device; take yours from the old `userdata` entry).
3. `fastboot flash boot out/boot.img`, then boot it. Talos won't start yet (`rawdump` holds no rootfs), but the
   debug link comes up: write the rootfs over it (`tools/pxput.sh out/rootfs.sqsh /pxt/rootfs.sqsh`, then
   `tools/pxn.sh 'dd if=/pxt/rootfs.sqsh of=/dev2/sda26 bs=1M conv=fsync'`; check that `sda26` is `rawdump`)
   and `tools/pxboot.sh`.
4. Talos is in maintenance mode. Generate a config with `cluster/pyxis.patch.yaml` (the single-node one used
   here: static LAN address on the dongle, the kubelet sysctls, and the install image below), apply it with
   `talosctl apply-config --insecure`, then `talosctl bootstrap`. Talos formats STATE and EPHEMERAL on first use.
   Keep the patch's `UnattendedInstallConfig`: with Talos' default installer image, a boot on which Talos found
   no installation on sda would write a new partition table there, over the bootloader partitions.

## Update

Talos and the kernel are both in the two images, and `installer/` packs them as an upgrade image that Talos'
upgrade API runs: CI publishes `ghcr.io/depau/talos-pyxis/installer` tagged with the Talos version
(`v1.14.7`) and with the commit (`sha-<commit>`). So upgrades work as on any Talos node:

```
talosctl -n <node> upgrade --image ghcr.io/depau/talos-pyxis/installer:v1.14.7
```

Talos pulls the image and runs its `/bin/installer` while the node keeps running. That writes `rootfs.sqsh` to
`rawdump` and `boot.img` to `boot`, reads both back from the disk, and puts the previous contents back if either
doesn't match (the upgrade then fails and the node keeps running unchanged). Then talosctl drains the node and
reboots it into the new images. The running system is unaffected by the writes: the initramfs copies the rootfs
into RAM at boot. `talosctl rollback` doesn't work here (it needs GRUB or systemd-boot); roll back by upgrading to
the previous image (`sha-<commit>`).

With [tuppr](https://tuppr.home-operations.com), a `TalosUpgrade` to `vX.Y.Z` swaps the tag of the node's install
image (`UnattendedInstallConfig` in `cluster/pyxis.patch.yaml`), so it pulls `…/installer:vX.Y.Z`: that tag must
have been built (bump `TALOS_VERSION` in `versions.env` and push). Kubernetes upgrades (`talosctl upgrade-k8s`,
tuppr's `KubernetesUpgrade`) only change the machine config and images, as on any node.

Without a registry, `tools/pxflash.sh out/boot.img boot` and `tools/pxflash.sh out/rootfs.sqsh rawdump` write
local builds from a privileged pod; then `talosctl reboot`.

## Dashboard

A wall dashboard on the screen: sway with a sidebar (clock, battery, a button per page), and pages as
full-screen windows, one workspace each, in a slideshow. The pages are Kubernetes cluster dashboards (nodes,
resources, pods needing attention, warnings; several clusters, each with its own API server and token) and a
TRMNL client, which polls a TRMNL server like a device does.

![The dashboard on the phone: a TRMNL screen with the date, Milan's weather and the month, then a cluster's
dashboard](dashboard/screenshot.png)

`dashboard/image` is the image (built by GitHub Actions as `ghcr.io/depau/talos-pyxis/dashboard:<commit>`), with
sway, waybar and the kiosk, plus the apps in `/usr/share/pyxis-dashboard/app`:

- `pyxis-kiosk <app_id> <title>=<url>...` (`dashboard/image/kiosk`, Rust and Slint, drawn in software): the
  pages as native windows of one process, from the server's JSON; sway places them by title. The url's path
  picks the page: `/trmnl`, `/menu` (the power menu, below), anything else a cluster's dashboard.
- `als.py`: eases the backlight to the ambient light sensor (host network for QRTR, privileged for sysfs).
- `slideshow.py [seconds]`: shows the next workspace when none was switched to for a while (run from sway), and
  closes windows that stayed black for a whole turn (a wedged page; the kiosk restarts).
- `dashboard.py`: the pages' data (`/api/state?cluster=<name>`, `/api/trmnl`, `/trmnl/image`, `/icons`).
- The power menu (`pyxis-kiosk <app_id> menu=http://127.0.0.1:<port>/menu`, its API on that port for the
  power button's binding). The power button shows it over the pages: the node's state, drain and
  uncordon, reboot and power off (through the Talos API), and the USB-C port's data role (host for a USB
  Ethernet adapter, device for USB networking to a router or PC) and power role (the phone powers the adapter
  from its battery: only with no charger on the port, which it checks, and back to charging at a battery floor).
- `netstatus.py`: the bar's network indicator: ETH or USB, amber NO API when the cluster doesn't answer, red NO
  LINK.

Also an icon font, "Pyxis Icons" (`dashboard/image/icons`: workspace icons for text-only places like waybar), and
a Kubernetes wallpaper for empty workspaces.

`dashboard/chart` deploys it: the compositor and the kiosk on the screen's node (DaemonSets: `nodeSelector`,
required), and the server with them, so a drain leaves the pages up. The power menu
is optional (`menu.enabled`); its reboot and power off need Talos API access for the release's namespace
(`menu.talos`, and a `KubeTalosAPIAccessConfig` on the control plane allowing `os:operator`).
GitHub Actions publishes it with each image, pinned to it, as `oci://ghcr.io/depau/talos-pyxis/charts/dashboard`.
Its pods are privileged (display, input, backlight) or mount host paths, so the namespace needs
`pod-security.kubernetes.io/enforce: privileged`. `values.yaml` describes the rest; for example:

```yaml
nodeSelector: { kubernetes.io/hostname: my-phone }
timezone: Europe/Rome
server:
  clusters:
    - { name: home, icon: "\ue001" }  # this cluster, through the chart's service account (read-only)
  trmnl: { url: https://trmnl.example.com, secret: trmnl-device }  # a Secret with "mac" and "api-key"
```

```sh
helm install wl-dashboard oci://ghcr.io/depau/talos-pyxis/charts/dashboard -n wl-dashboard -f values.yaml
```

The pages draw on the host's runtime directory (`runtimeDir`, `/var/run/wl-dashboard`), where the compositor's
Wayland socket is. A screenshot: `grim` in the compositor's `sway` container (`WAYLAND_DISPLAY=wayland-1`).

## Audio

ALSA card 0 (`sdm660 - Xiaomi Mi 9 Lite`) works through the aDSP; a pod needs `/dev/snd` (privileged). The mixer
routes are lost at every reboot, so an app sets them when it starts. Routing found with nura's pyxis profile
(`alsa-ucm-conf-qcom-sdm670`, which only covers calls) and tested by recording the speaker:

```sh
A() { amixer -c0 -q cset "name=$1" "$2"; }
# speaker (TAS2562): play on hw:0,0, 48 kHz. Amp Gain goes up to 28 for a louder speaker
A 'ASI1 Sel' Left; A 'Amp Gain Volume' 12; A 'Digital Volume Control' 110
A 'PRI_MI2S_RX Audio Mixer MultiMedia1' 1
# earpiece (top, by the camera): play on hw:0,1
A 'LPI_MI2S_RX_0 Audio Mixer MultiMedia2' 1; A 'Digital RX1 MIX1 INP1' RX1; A 'Analog RDAC2 MUX' RX1
A 'Analog EAR_S' Switch; A 'Digital RX1 Digital Volume' 84
# microphones: capture on hw:0,2, channel 0 bottom mic (ADC1), channel 1 top mic (ADC2 from INP3)
A 'Digital CIC1 MUX' AMIC; A 'Digital CIC2 MUX' AMIC; A 'Analog ADC2 MUX' INP3
A 'Analog ADC1 Volume' 8; A 'Analog ADC2 Volume' 8
A 'Digital DEC1 MUX' ADC1; A 'Digital DEC2 MUX' ADC2
A 'MultiMedia3 Mixer LPI_MI2S_TX_3' 1
```

The speaker is loud in the mics (about 15 dB over the room at -20 dBFS): playing while listening needs echo
cancellation.

## Debug link

On the PC cable the phone is a USB gadget: serial console (`/dev/ttyACM*`, `tools/pxsh.py`) and RNDIS. Give the
PC side `10.0.0.1/24`; the phone is `10.0.0.2`. Port 2323 is a root shell bound to that address only
(`tools/pxn.sh 'cmd'`, `tools/pxput.sh` to copy files). It lives in a tmpfs at `/pxt` with busybox; `/pxp` is
`/proc` (the Talos root is `/pxp/1/root`), `/pxs` is `/sys`, `/dev2` is devtmpfs.

- Reboot with `reboot -f -n` (`tools/pxboot.sh`): `sync` can hang, and sysrq-b skips the device shutdown that
  flushes the UFS write cache, losing recent writes.
- Unauthenticated root on the USB link: only connect the phone to a PC you trust.

## Credits

The SDM670 mainline kernel (gitlab.com/sdm670-mainline), nura and its pyxis port (firmware packaging,
kernel config), linux-msm's hexagonrpc and libssc, and Sidero Labs' Talos.
