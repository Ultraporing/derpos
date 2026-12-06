"""Converts a 512-byte-sector GPT test image into one for a disk with 4096-byte sectors.

    python tools/mk4k.py in.img out.img

The partitions keep their byte positions; only the partition table is rewritten."""
import struct
import sys
import zlib

if len(sys.argv) != 3:
    sys.exit(__doc__)
src = open(sys.argv[1], "rb").read()
assert src[512:520] == b"EFI PART", "not a GPT image"
count, size = struct.unpack_from("<II", src, 512 + 80)
table = src[1024:1024 + count * size]
entries = []
for i in range(count):
    e = table[i * size:(i + 1) * size]
    if e[:16] != bytes(16):
        first, last = struct.unpack_from("<QQ", e, 32)
        entries.append((e[:32], first * 512 // 4096, (last + 1) * 512 // 4096 - 1, e[48:]))
total = len(src) // 4096
tab = bytearray(128 * 128)
for i, (head, first, last, tail) in enumerate(entries):
    tab[i * 128:(i + 1) * 128] = head + struct.pack("<QQ", first, last) + tail
tab = bytes(tab)
disk_guid = src[512 + 56:512 + 72]


def header(current, other, first_usable, last_usable, table_lba):
    h = bytearray(92)
    h[:8] = b"EFI PART"
    struct.pack_into("<IIIIQQQQ", h, 8, 0x10000, 92, 0, 0, current, other, first_usable, last_usable)
    h[56:72] = disk_guid
    struct.pack_into("<QIII", h, 72, table_lba, 128, 128, zlib.crc32(tab))
    struct.pack_into("<I", h, 16, zlib.crc32(bytes(h)))
    return bytes(h)


out = bytearray(total * 4096)
mbr = bytearray(512)
mbr[446:462] = struct.pack("<BBBBBBBBII", 0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF, 1, min(total - 1, 0xFFFFFFFF))
mbr[510:512] = b"\x55\xAA"
out[:512] = mbr
out[4096:4096 + 92] = header(1, total - 1, 34, total - 34, 2)
out[8192:8192 + len(tab)] = tab
for _, first, last, _ in entries:
    out[first * 4096:(last + 1) * 4096] = src[first * 4096:(last + 1) * 4096]
backup_table = (total - 33) * 4096
out[backup_table:backup_table + len(tab)] = tab
out[(total - 1) * 4096:(total - 1) * 4096 + 92] = header(total - 1, 1, 34, total - 34, total - 33)
open(sys.argv[2], "wb").write(out)
