#!/usr/bin/env python3
"""Turn the kernel's sdm710-xiaomi-pyxis.dtb into a DTB the stock bootloader (ABL) accepts and boots.

    mkabl.py <kernel dtb> <overlay-symbols.txt> <out dtb>

DTC: the dtc to use, default `dtc`. The DTB goes through DTS text and back, which some dtc releases don't
round-trip: Ubuntu 24.04's turns the 4 bytes of bob's regulator-min-microvolt (00 32 4b 00, printed as
"", "2K") into 3. build.sh uses the dtc built in the kernel tree.

ABL picks the DTB by qcom,msm-id/board-id and then applies the stock dtbo overlay to it:
- msm-id: upstream has <0x360 ...>, a decimal-as-hex typo for SDM710's soc id 360 (0x168).
- board-id <0 0>: what the stock overlay for pyxis (dtbo index 2) matches.
- The stock overlay references 153 labels of the downstream DTB (its __fixups__). libufdt fails the whole
  boot unless every one resolves, so a disabled dummy node gets one phandled child per label, plus the
  __symbols__ pointing at them: the overlay lands in that subtree and changes nothing that is used.
- USB: dual role with a userspace role switch, peripheral by default (the initramfs switches to host when
  no PC answers on the USB link, for a USB Ethernet dongle). The ID-pin extcon goes: following it, the
  controller flips back to peripheral once a PD charger on the dongle negotiates.
- compatible: the device's own, as nura ships it, instead of the upstream MTP one.
- Charge limit: the phone stays plugged in, so the charger's float voltage is 3.85 V, a storage level (about
  half charged), instead of the cell's 4.40 V design maximum: a lithium cell ages fastest held full. The PMIC
  itself holds it there and powers the phone from USB, whatever runs or crashes above it. It can't bring down a
  battery charged higher (by another OS): the initramfs runs the phone from it until it's down to this.
"""
import os
import re
import subprocess
import sys

kernel_dtb, symbols_file, out_dtb = sys.argv[1:4]
DTC = os.environ.get("DTC", "dtc")
dts = subprocess.run([DTC, "-q", "-I", "dtb", "-O", "dts", kernel_dtb], check=True,
                     capture_output=True, text=True).stdout
# the edits below work on DTS text: make sure this dtc gives back exactly the DTB it read
if subprocess.run([DTC, "-q", "-I", "dts", "-O", "dtb", "-"], input=dts.encode(), check=True,
                  capture_output=True).stdout != open(kernel_dtb, "rb").read():
    sys.exit(f"mkabl: {DTC} doesn't round-trip {kernel_dtb} through DTS; use another dtc (DTC=...)")


def sub_once(pattern, repl, text):
    new, n = re.subn(pattern, repl, text, count=1, flags=re.M)
    if n != 1:
        sys.exit(f"mkabl: pattern not found: {pattern}")
    return new


dts = sub_once(r'^\tcompatible = .*;$', '\tcompatible = "xiaomi,pyxis", "qcom,sdm670";', dts)
dts = sub_once(r'^\tqcom,msm-id = .*;$', '\tqcom,msm-id = <0x168 0x00 0x189 0x00>;', dts)
dts = sub_once(r'^\tqcom,board-id = .*;$', '\tqcom,board-id = <0x00 0x00>;', dts)
dts = sub_once(r'^(\t\tcompatible = "simple-battery";)$',
               r'\1\n\t\tconstant-charge-voltage-max-microvolt = <3850000>;', dts)
dts = sub_once(r'^(\t+)dr_mode = "peripheral";\n\1extcon = <0x[0-9a-f]+>;$',
               r'\1dr_mode = "otg";\n\1usb-role-switch;\n\1role-switch-default-mode = "peripheral";', dts)

if "__symbols__" in dts:
    sys.exit("mkabl: kernel DTB already has __symbols__, merge them instead")
symbols = [s for s in open(symbols_file).read().split() if s]
phandle = max(int(p, 16) for p in re.findall(r'phandle = <(0x[0-9a-f]+)>', dts))
children = "".join(f"\t\t{s} {{\n\t\t\tphandle = <{hex(phandle + 1 + i)}>;\n\t\t}};\n\n"
                   for i, s in enumerate(symbols))
refs = "".join(f'\t\t{s} = "/pyxis-abl-dummy/{s}";\n' for s in symbols)
extra = (f'\n\tpyxis-abl-dummy {{\n\t\tstatus = "disabled";\n\n{children}\t}};\n'
         f'\n\t__symbols__ {{\n{refs}\t}};\n')
root_end = dts.rindex("\n};")
dts = dts[:root_end] + extra + dts[root_end:]

subprocess.run([DTC, "-q", "-I", "dts", "-O", "dtb", "-o", out_dtb, "-"], input=dts, check=True, text=True)
