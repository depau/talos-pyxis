#!/usr/bin/env python3
"""Turn the kernel's sdm710-xiaomi-pyxis.dtb into a DTB the stock bootloader (ABL) accepts and boots.

    mkabl.py <kernel dtb> <overlay-symbols.txt> <out dtb>

ABL picks the DTB by qcom,msm-id/board-id and then applies the stock dtbo overlay to it:
- msm-id: upstream has <0x360 ...>, a decimal-as-hex typo for SDM710's soc id 360 (0x168).
- board-id <0 0>: what the stock overlay for pyxis (dtbo index 2) matches.
- The stock overlay references 153 labels of the downstream DTB (its __fixups__). libufdt fails the whole
  boot unless every one resolves, so a disabled dummy node gets one phandled child per label, plus the
  __symbols__ pointing at them: the overlay lands in that subtree and changes nothing that is used.
- USB: dual role with a userspace role switch, peripheral by default (the initramfs switches to host when
  no PC answers on the USB link, for a USB Ethernet dongle). The ID-pin extcon goes: following it, the
  controller flips back to peripheral once a PD charger on the dongle negotiates.
- compatible: the device's own, as postmarketOS ships it, instead of the upstream MTP one.
"""
import re
import subprocess
import sys

kernel_dtb, symbols_file, out_dtb = sys.argv[1:4]
dts = subprocess.run(["dtc", "-q", "-I", "dtb", "-O", "dts", kernel_dtb], check=True,
                     capture_output=True, text=True).stdout


def sub_once(pattern, repl, text):
    new, n = re.subn(pattern, repl, text, count=1, flags=re.M)
    if n != 1:
        sys.exit(f"mkabl: pattern not found: {pattern}")
    return new


dts = sub_once(r'^\tcompatible = .*;$', '\tcompatible = "xiaomi,pyxis", "qcom,sdm670";', dts)
dts = sub_once(r'^\tqcom,msm-id = .*;$', '\tqcom,msm-id = <0x168 0x00 0x189 0x00>;', dts)
dts = sub_once(r'^\tqcom,board-id = .*;$', '\tqcom,board-id = <0x00 0x00>;', dts)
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

subprocess.run(["dtc", "-q", "-I", "dts", "-O", "dtb", "-o", out_dtb, "-"], input=dts, check=True, text=True)
