#!/usr/bin/env python3
"""Android boot image, header version 2, as ABL on pyxis expects it; output identical to AOSP mkbootimg.

    mkbootimg.py <kernel> <ramdisk> <dtb> <cmdline> <out>

Layout: header page, kernel, ramdisk, DTB, each padded to the page size. Load addresses are fixed: base 0,
kernel 0x8000, ramdisk 0x1000000, tags 0x100, DTB 0x1f00000 (AOSP's default); no second stage.
"""
import hashlib
import struct
import sys

PAGE = 4096
KERNEL_ADDR, RAMDISK_ADDR, TAGS_ADDR, DTB_ADDR = 0x8000, 0x1000000, 0x100, 0x1f00000
HEADER_V2_SIZE = 1660

kernel, ramdisk, dtb = (open(p, "rb").read() for p in sys.argv[1:4])
cmdline = sys.argv[4].encode()
if len(cmdline) > 512 + 1024:
    sys.exit("mkbootimg: cmdline too long")

# image id: SHA-1 over each section and its size (second stage and recovery DTBO are empty)
sha = hashlib.sha1()
for blob in (kernel, ramdisk, b"", b"", dtb):
    sha.update(blob)
    sha.update(struct.pack("<I", len(blob)))

header = b"ANDROID!" + struct.pack(
    "<10I", len(kernel), KERNEL_ADDR, len(ramdisk), RAMDISK_ADDR, 0, 0, TAGS_ADDR, PAGE, 2, 0)
header += struct.pack("<16s512s32s1024s", b"", cmdline[:512], sha.digest(), cmdline[512:])
header += struct.pack("<IQIIQ", 0, 0, HEADER_V2_SIZE, len(dtb), DTB_ADDR)
assert len(header) == HEADER_V2_SIZE


def padded(blob):
    return blob + b"\0" * (-len(blob) % PAGE)


with open(sys.argv[5], "wb") as out:
    for blob in (header, kernel, ramdisk, dtb):
        out.write(padded(blob))
