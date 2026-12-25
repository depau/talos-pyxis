#!/bin/bash
# Build Talos for the Xiaomi Mi 9 Lite (pyxis): out/boot.img (kernel + DTB + wrapper initramfs, for the
# `boot` partition) and out/rootfs.sqsh (Talos rootfs, for the `rawdump` partition). See README.md.
#
#   ./build.sh [stage...]     stages: fetch kernel machined dtb rootfs initramfs image (default: all), and
#                             installer (the upgrade image, see the function)
#
# BUILD_DIR (default ./build) holds sources and intermediates; stages reuse what is already there.
set -euo pipefail
cd "$(dirname "$0")"
REPO=$PWD
. ./versions.env
B=$(realpath -m "${BUILD_DIR:-build}") OUT=$REPO/out
mkdir -p "$B" "$OUT"
K=$B/linux-$KERNEL_TAG KR=7.3.7-sdm670
RAWDUMP_SIZE=134217728  # the rootfs partition
CMDLINE="console=tty0 loglevel=7 panic=20 fbcon=font:TER16x32 drm.fbdev_margin_top=64 drm.fbdev_margin_bottom=32 slab_nomerge pti=on modprobe.blacklist=ath10k_snoc talos.platform=metal net.ifnames=0 ip=10.0.0.2:::255.255.255.0:pyxis:usb0:off"
log() { echo "== $*" >&2; }
# the alpine tag is pulled for arm64 too (sensor userland, busybox): name the platform of host-side steps
case $(uname -m) in x86_64) HOST_PLATFORM=linux/amd64 ;; aarch64) HOST_PLATFORM=linux/arm64 ;; *) HOST_PLATFORM=linux/$(uname -m) ;; esac

# the files of an arm64 image, as a tar stream
image_files() {
	local c
	c=$(docker create --platform linux/arm64 "$1" /none)
	docker export "$c"
	docker rm "$c" >/dev/null
}

# $B/<name>/rootfs: the files of the siderolabs/<name> extension of this Talos release, as Image Factory would pick it
extension() {
	[ -d "$B/$1" ] && return
	local ref
	ref=$(image_files "ghcr.io/siderolabs/extensions:$TALOS_VERSION" | tar xO image-digests | awk -v n="/$1:" 'index($0, n) && !r {print; r=1}')
	log "$1 extension $ref"
	rm -rf "$B/$1.tmp" && mkdir -p "$B/$1.tmp"
	image_files "$(echo "$ref" | sed -E 's/:[^:/@]+@/@/')" | tar x -C "$B/$1.tmp" rootfs
	mv "$B/$1.tmp" "$B/$1"
}

fetch() {
	[ -d "$K" ] || { log "kernel $KERNEL_TAG"; curl -fsSL "$KERNEL_URL" | tar xz -C "$B"; }
	[ -d "$B/talos" ] || { log "talos $TALOS_VERSION"; git clone -q --depth 1 -b "$TALOS_VERSION" https://github.com/siderolabs/talos "$B/talos"; }
	local gobd
	gobd=$(awk '$1 == "github.com/siderolabs/go-blockdevice/v2" {print $2; exit}' "$B/talos/go.mod")
	[ -d "$B/go-blockdevice" ] || { log "go-blockdevice $gobd"; git clone -q --depth 1 -b "$gobd" https://github.com/siderolabs/go-blockdevice "$B/go-blockdevice"; }
	if [ ! -d "$B/talos-initramfs" ]; then
		log "talos initramfs"
		mkdir -p "$B/talos-initramfs"
		curl -fsSL "https://github.com/siderolabs/talos/releases/download/$TALOS_VERSION/initramfs-arm64.xz" \
			| zstd -dc | (cd "$B/talos-initramfs" && cpio -id --quiet)  # zstd, despite the name
	fi
	if [ ! -d "$B/fwpkg" ]; then
		log "device firmware"
		mkdir -p "$B/fwpkg" && curl -fsSL "$FIRMWARE_PKG_URL" | tar xz -C "$B/fwpkg" 2>/dev/null
		# 2026.12-r2 lost venus (pmaports 7ddd355e, "clean up APKBUILD"): the same file from the package's source
		local venus=$B/fwpkg/usr/lib/firmware/qcom/sdm710/pyxis/venus.mbn.zst
		[ -f "$venus" ] || curl -fsSL "$VENUS_URL" | zstd -q -19 -o "$venus"
	fi
	extension gvisor
	extension btrfs
	if [ ! -d "$B/linux-firmware" ]; then
		log "linux-firmware $LINUX_FIRMWARE_TAG"
		local f
		for f in qcom/a630_sqe.fw qcom/a630_gmu.bin rtl_nic/rtl8153a-2.fw rtl_nic/rtl8153a-3.fw rtl_nic/rtl8153a-4.fw \
			rtl_nic/rtl8153b-2.fw rtl_nic/rtl8153c-1.fw rtl_nic/rtl8156a-2.fw rtl_nic/rtl8156b-2.fw; do
			curl -fsSL --create-dirs -o "$B/linux-firmware.tmp/$f" \
				"https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/$f?h=$LINUX_FIRMWARE_TAG"
		done
		mv "$B/linux-firmware.tmp" "$B/linux-firmware"
	fi
}

kernel() {
	log "kernel"
	if [ ! -f "$K/.pyxis-patched" ]; then
		for p in "$REPO"/kernel/patches/*.patch; do patch -d "$K" -p1 -s < "$p"; done
		touch "$K/.pyxis-patched"
	fi
	# one make invocation for config, build and install: a different CC between them rebuilds everything
	# LLVM=1 uses clang/ld.lld from PATH; LLVM=-23 selects versioned ones (clang-23, ...)
	local llvm=${LLVM:-1}
	local kmake=(make -C "$K" ARCH=arm64 LLVM="$llvm" KBUILD_BUILD_USER=pyxis KBUILD_BUILD_HOST=talos)
	command -v ccache >/dev/null && kmake+=(CC="ccache clang${llvm#1}")
	cp "$REPO/kernel/config-base" "$K/.config"
	(cd "$K" && scripts/kconfig/merge_config.sh -m .config "$REPO/kernel/pyxis-talos.config" >/dev/null)
	"${kmake[@]}" -s olddefconfig
	local l want got bad=0
	for l in $(grep -oE '^CONFIG_[A-Za-z0-9_]+' "$REPO/kernel/pyxis-talos.config"); do
		want=$(grep -E "^$l=" "$REPO/kernel/pyxis-talos.config" | tail -1 | cut -d= -f2)
		got=$(grep -E "^$l=" "$K/.config" | cut -d= -f2 || true)
		[ "$want" = "$got" ] || { echo "kernel config: $l wants $want, got ${got:-unset}" >&2; bad=1; }
	done
	[ $bad = 0 ]
	"${kmake[@]}" -j"$(nproc)" Image.gz modules dtbs
	rm -rf "$B/mods"
	"${kmake[@]}" -s INSTALL_MOD_PATH="$B/mods" INSTALL_MOD_STRIP=1 modules_install
	rm -f "$B/mods/lib/modules/$KR/build" "$B/mods/lib/modules/$KR/source"
	[ -d "$B/mods/lib/modules/$KR" ] || { echo "kernel release is not $KR" >&2; exit 1; }
}

# Talos' machined with fixes this device needs (talos/patches): an 8 KiB partition in the stock GPT made the
# block probe fail for the whole disk, CONFIG_MODULE_DECOMPRESS adds a plain file under /sys/module, with no
# GRUB or systemd-boot to kexec into every reboot failed its shutdown sequence, and with no SMBIOS there was no
# SystemInformation (disk encryption needs its UUID).
machined() {
	log "machined"
	if [ ! -f "$B/talos/.pyxis-patched" ]; then
		for p in "$REPO"/talos/patches/talos-*.patch; do patch -d "$B/talos" -p1 -s < "$p"; done
		patch -d "$B/go-blockdevice" -p1 -s < "$REPO/talos/patches/go-blockdevice-0001-skip-partitions-too-small-to-probe.patch"
		(cd "$B/talos" && go work edit -replace "github.com/siderolabs/go-blockdevice/v2=$B/go-blockdevice")
		# version data the release build writes (Dockerfile); the tag is already in the tree
		git -C "$B/talos" rev-parse --short=8 HEAD | tr -d '\n' > "$B/talos/pkg/machinery/gendata/data/sha"
		touch "$B/talos/.pyxis-patched"
	fi
	(cd "$B/talos/internal/app/machined" && GOTOOLCHAIN=$GO_TOOLCHAIN CGO_ENABLED=0 GOOS=linux GOARCH=arm64 \
		go build -tags tcell_minimal,grpcnotrace \
		-ldflags "-s -w -X golang.zx2c4.com/wireguard/ipc.socketDirectory=/system/wireguard-sock" \
		-o "$B/machined" .)
}

dtb() {
	log "dtb"
	# the kernel tree's dtc: the same release on every build host (mkabl.py)
	DTC=$K/scripts/dtc/dtc python3 "$REPO/dtb/mkabl.py" "$K/arch/arm64/boot/dts/qcom/sdm710-xiaomi-pyxis.dtb" \
		"$REPO/dtb/overlay-symbols.txt" "$B/pyxis-abl.dtb"
}

# Light-sensor userland: the ADSP sensor domain reads its registry through hexagonrpcd (started by the
# initramfs), from an Alpine root shipped in the Talos rootfs. ssccli runs in the dashboard's own image.
sensors() {
	log "sensor userland (alpine $ALPINE)"
	docker run --rm --platform linux/arm64 -v "$B:/b" "alpine:$ALPINE" sh -euc "
		apk add -q hexagonrpcd >/dev/null
		mkdir -p /usr/share/qcom/sdm670/Xiaomi
		cp -a /b/fwpkg/usr/share/qcom/sdm670/Xiaomi/pyxis /usr/share/qcom/sdm670/Xiaomi/
		rm -rf /usr/share/qcom/sdm670/Xiaomi/pyxis/dsp/cdsp /var/cache/apk/*
		tar cf /b/sensors.tar --exclude=./b --exclude=./proc --exclude=./sys --exclude=./dev -C / ."
}

# gVisor (runsc), as the siderolabs/gvisor extension installs it: Talos merges /etc/cri/conf.d/*.part into
# containerd's config. Binaries stripped to fit rawdump; no runsc-kvm handler, the phone has no /dev/kvm.
gvisor() {
	log "gvisor"
	local G=$B/gvisor/rootfs f
	rm -rf "$B/gvisor-root" && mkdir -p "$B/gvisor-root/usr/local/bin/gvisor-bin" "$B/gvisor-root/etc/cri/conf.d"
	# gvisor-bin/: the sentry and other helpers runsc starts, separate binaries since 20261207
	for f in $(cd "$G/usr/local/bin" && find . -type f -printf '%P\n'); do
		"llvm-strip${LLVM:+${LLVM#1}}" -o "$B/gvisor-root/usr/local/bin/$f" "$G/usr/local/bin/$f"
	done
	cp "$G/etc/cri/conf.d/10-gvisor.part" "$G/etc/cri/conf.d/runsc.toml" "$B/gvisor-root/etc/cri/conf.d/"
}

# btrfs-progs from the siderolabs/btrfs extension, for Talos to format and grow btrfs volumes (local-fast). Only
# mkfs.btrfs and btrfs: the module is this kernel's own (CONFIG_BTRFS_FS=m), not the extension's.
btrfs() {
	log "btrfs"
	local f
	rm -rf "$B/btrfs-root" && mkdir -p "$B/btrfs-root/usr/local/bin"
	for f in btrfs mkfs.btrfs; do
		"llvm-strip${LLVM:+${LLVM#1}}" -o "$B/btrfs-root/usr/local/bin/$f" "$B/btrfs/rootfs/usr/local/bin/$f"
	done
}

rootfs() {
	sensors
	gvisor
	btrfs
	log "rootfs"
	rm -rf "$B/fw" && mkdir -p "$B/fw/qcom/sdm710/pyxis"
	local f
	for f in adsp cdsp a615_zap venus; do cp "$B/fwpkg/usr/lib/firmware/qcom/sdm710/pyxis/$f.mbn.zst" "$B/fw/qcom/sdm710/pyxis/"; done
	cp "$B/fwpkg/usr/lib/firmware/qcom/sdm710/pyxis/"{adspr,adspua,cdspr}.jsn "$B/fwpkg/usr/lib/firmware/qcom/sdm710/pyxis/Global_cal.acdb" \
		"$B/fw/qcom/sdm710/pyxis/"
	(cd "$B/linux-firmware" && find . -type f | while read -r f; do
		mkdir -p "$B/fw/$(dirname "$f")" && zstd -q -19 -f "$f" -o "$B/fw/$f.zst"; done)
	docker run --rm --platform "$HOST_PLATFORM" -v "$B:/b" "alpine:$ALPINE" sh -euc "
		apk add -q squashfs-tools
		unsquashfs -q -no-xattrs -d /r /b/talos-initramfs/rootfs.sqsh
		install -m 0755 /b/machined /r/usr/bin/init
		rm -rf /r/usr/lib/modules/* && cp -a /b/mods/lib/modules/$KR /r/usr/lib/modules/
		cp -a /b/fw/. /r/usr/lib/firmware/
		S=/r/usr/libexec/pyxis/sensors && mkdir -p \$S && tar xf /b/sensors.tar -C \$S && mkdir -p \$S/dev \$S/proc \$S/sys
		cp -a /b/gvisor-root/. /r/
		cp -a /b/btrfs-root/. /r/
		chown -R 0:0 /r/usr/lib/modules /r/usr/lib/firmware /r/usr/libexec/pyxis /r/usr/local/bin /r/etc/cri/conf.d
		rm -f /b/rootfs.sqsh
		mksquashfs /r /b/rootfs.sqsh -comp xz -b 128K -noappend -no-progress -no-xattrs -quiet"
	[ "$(stat -c %s "$B/rootfs.sqsh")" -le $RAWDUMP_SIZE ] || { echo "rootfs larger than rawdump" >&2; exit 1; }
	cp "$B/rootfs.sqsh" "$OUT/rootfs.sqsh"
}

# The bootloader can't load the full Talos initramfs (rootfs included), so `boot` holds a small one: Talos'
# own /init, kmod, busybox and the modules; initramfs/init sets up the USB debug link and copies the
# rootfs from `rawdump` before handing over to Talos.
initramfs() {
	log "initramfs"
	local I=$B/initramfs T=$B/talos-initramfs R=$B/rootfs-extract
	rm -rf "$I" "$R" && mkdir -p "$I/bin" "$I/sbin" "$I/usr/lib/modules" "$R"
	unsquashfs -q -no-xattrs -f -d "$R" "$T/rootfs.sqsh" usr/bin/modprobe usr/lib/libcrypto.so.4 usr/lib/ld-musl-aarch64.so.1 >/dev/null
	cp "$T/init" "$I/talos-init"
	cp "$R/usr/bin/modprobe" "$I/sbin/modprobe"
	cp -L "$R/usr/lib/libcrypto.so.4" "$R/usr/lib/ld-musl-aarch64.so.1" "$I/usr/lib/"
	ln -s usr/lib "$I/lib"
	docker run --rm --platform linux/arm64 -v "$I:/i" "alpine:$ALPINE" sh -euc \
		"apk add -q busybox-static && cp /bin/busybox.static /i/bin/busybox"
	cp -a "$B/mods/lib/modules/$KR" "$I/usr/lib/modules/"
	install -m 0755 "$REPO/initramfs/init" "$I/init"
	(cd "$I" && find . -print0 | sort -z | cpio --reproducible -H newc -0 -o --quiet | zstd -q -T0 -19) > "$B/initramfs.zst"
}

image() {
	log "boot image"
	python3 "$REPO/boot/mkbootimg.py" "$K/arch/arm64/boot/Image.gz" "$B/initramfs.zst" "$B/pyxis-abl.dtb" \
		"$CMDLINE" "$OUT/boot.img"
	[ "$(stat -c %s "$OUT/boot.img")" -le 134217728 ] || { echo "boot.img larger than the boot partition" >&2; exit 1; }
	ls -la "$OUT"
}

# Upgrade image for `talosctl upgrade` and tuppr (installer/). Not a default stage. INSTALLER_IMAGE: tags
# (space-separated); PUSH=1 pushes them instead of loading the image into the local docker.
installer() {
	log "installer image"
	local ctx=$B/installer-ctx tags=()
	rm -rf "$ctx" && mkdir -p "$ctx"
	cp "$REPO/installer/installer" "$REPO/installer/Dockerfile" "$OUT/boot.img" "$OUT/rootfs.sqsh" "$ctx/"
	for t in ${INSTALLER_IMAGE:-talos-pyxis-installer}; do tags+=(-t "$t"); done
	docker buildx build --platform linux/arm64 "${tags[@]}" $([ -n "${PUSH:-}" ] && echo --push || echo --load) "$ctx"
}

stages=("$@")
[ ${#stages[@]} -gt 0 ] || stages=(fetch kernel machined dtb rootfs initramfs image)
for s in "${stages[@]}"; do "$s"; done
