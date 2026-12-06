#!/usr/bin/env python3
"""Puts a filesystem image into a disk image with an MBR, as partition 1.

    python tools/mbrwrap.py filesystem.img disk.img     (refuses to overwrite)
"""
import struct
import sys

START = 2048  # sectors

data = open(sys.argv[1], "rb").read()
mbr = bytearray(512)
mbr[446:462] = struct.pack("<B3sB3sII", 0, b"\0\0\0", 0x07, b"\0\0\0", START, len(data) // 512)
mbr[510:] = b"\x55\xaa"
with open(sys.argv[2], "xb") as f:
    f.write(mbr)
    f.seek(START * 512)
    f.write(data)
