"""Converts GNU Unifont into the glyph table the kernel includes.

    python -I tools/mkunifont.py <unifont-X.hex[.gz]> <unifont-combining-X.txt> <OFL-1.1.txt>
                                 kernel/src/unifont.bin kernel/src/unifont-LICENSE.txt

Get the first two from font/precompiled/ of the release tarball
(https://ftp.gnu.org/gnu/unifont/, check the .sig), the third from its top
directory. The font is used under the SIL Open Font License 1.1; the notice
and licence are written to the licence file and appended to the table.
The checked-in table: Unifont 18.0.02, Python 3.15 (unicodedata 17.0.0).

Table, little-endian (read by kernel/src/text.rs):
    "DUF1", u32 number of pages
    u16[256]      page of code points (n << 8), 0xFFFF: none
    u32[256] each page: one entry per code point, 0xFFFFFFFF: no glyph
                  bits 0-19  bitmap offset / 16
                  bits 20-24 combining marks: pixels left of the pen position
                  bit 30     16 pixels wide (two cells), else 8
                  bit 31     zero width
    bitmaps       16 rows of 1 or 2 bytes, leftmost pixel in the top bit
    notice and licence, UTF-8
"""
import gzip
import struct
import sys
import unicodedata

NOTICE = """The glyph table of DerpOS (kernel/src/unifont.bin) is a converted form of GNU
Unifont (https://unifoundry.com/unifont/), used under the SIL Open Font License
version 1.1 (Unifont is also available under the GNU GPL 2+ with the font
embedding exception).

Copyright (C) 1998-2026 Roman Czyborra, Paul Hardy, Qianqian Fang, Andrew Miller,
Johnnie Weaver, David Corbett, Ælla Chiana Moskopp, Rebecca Bettencourt,
Minseo Lee, Ho-Seok Ee, et al.

"""
# format characters that are visible and take a column
VISIBLE_FORMAT = {0xAD, 0x600, 0x601, 0x602, 0x603, 0x604, 0x605, 0x6DD, 0x70F, 0x890, 0x891, 0x8E2}


def read(path):
    with (gzip.open if path.endswith(".gz") else open)(path, "rt", encoding="utf-8") as f:
        return f.read()


def main(hex_path, combining_path, licence_path, table_path, notice_path):
    glyphs = {}
    for line in read(hex_path).split():
        code, bits = line.split(":")
        if int(code, 16) <= 0xFFFF:
            if len(bits) not in (32, 64):
                sys.exit(f"unexpected glyph size at {code}")
            glyphs[int(code, 16)] = bytes.fromhex(bits)
    offsets = {int(k, 16): int(v) for k, v in (line.split(":") for line in read(combining_path).split())}

    bitmaps, seen, entries = bytearray(), {}, {}
    for code, bitmap in sorted(glyphs.items()):
        category = unicodedata.category(chr(code))
        invisible = (category == "Cf" and code not in VISIBLE_FORMAT) or code == 0x200B
        mark = category in ("Mn", "Me") or (category == "Cn" and code in offsets)
        zero = invisible or mark or 0x1160 <= code <= 0x11FF  # Hangul vowels and finals
        if invisible:
            bitmap = bytes(len(bitmap))  # Unifont draws a labelled box
        wide = len(bitmap) == 32
        shift = 0
        if zero:
            shift = min(-offsets.get(code, 0), 16) or (16 if wide else 8)
        if bitmap not in seen:
            seen[bitmap] = len(bitmaps) // 16
            bitmaps += bitmap
        entries[code] = seen[bitmap] | shift << 20 | wide << 30 | zero << 31

    pages = sorted({code >> 8 for code in entries})
    index = [pages.index(n) if n in pages else 0xFFFF for n in range(256)]
    notice = NOTICE + read(licence_path).replace("\r", "")
    notice = "\n".join(line.rstrip() for line in notice.split("\n"))
    out = bytearray(b"DUF1" + struct.pack("<I256H", len(pages), *index))
    for page in pages:
        out += struct.pack("<256I", *(entries.get(page << 8 | n, 0xFFFFFFFF) for n in range(256)))
    out += bitmaps + notice.encode()
    with open(table_path, "wb") as f:
        f.write(out)
    with open(notice_path, "w", encoding="utf-8", newline="\n") as f:
        f.write(notice)
    print(f"{len(entries)} glyphs, {len(pages)} pages, {len(out)} bytes")


if len(sys.argv) != 6:
    sys.exit(__doc__)
main(*sys.argv[1:])
