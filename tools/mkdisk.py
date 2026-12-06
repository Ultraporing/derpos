"""Creates a GPT test disk: a FAT32 partition and an empty Linux partition.

    python tools/mkdisk.py build/disk.img          create (refuses to overwrite)
    python tools/mkdisk.py disk.img DEMO.ELF=file   ... with extra files
    python tools/mkdisk.py --check build/disk.img  verify the FAT32 structure
"""
import struct
import sys
import uuid
import zlib

SECTOR = 512
DISK_SECTORS = 96 * 2048
FAT_START_LBA, FAT_SECTORS_TOTAL = 2048, 64 * 2048
LINUX_START = FAT_START_LBA + FAT_SECTORS_TOTAL
RESERVED, FATS, FATSZ = 32, 2, 1024
DATA = RESERVED + FATS * FATSZ
BASIC = uuid.UUID("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")
LINUX = uuid.UUID("0FC63DAF-8483-4772-8E79-3D69D8477DE4")
LONG_NAME = "A long file name.txt"


def dirent(name, attr, cluster, size):
    return struct.pack("<11sB8xH4xHI", name, attr, cluster >> 16, cluster & 0xFFFF, size)


def lfn(name, short):
    checksum = 0
    for b in short:
        checksum = (((checksum & 1) << 7) + (checksum >> 1) + b) & 0xFF
    units = list(name.encode("utf-16-le"))
    chars = [units[i] | units[i + 1] << 8 for i in range(0, len(units), 2)] + [0]
    while len(chars) % 13:
        chars.append(0xFFFF)
    out = []
    for n in range(len(chars) // 13):
        c = chars[n * 13:n * 13 + 13]
        seq = (n + 1) | (0x40 if n == len(chars) // 13 - 1 else 0)
        out.append(struct.pack("<B5HBBB6HH2H", seq, *c[:5], 0x0F, 0, checksum, *c[5:11], 0, *c[11:]))
    return b"".join(reversed(out))


def create(path, extra=()):
    """extra: ("NAME.EXT", bytes) files to add to the FAT32 root (8.3 names)."""
    img = bytearray(DISK_SECTORS * SECTOR)

    def put(lba, data):
        img[lba * SECTOR:lba * SECTOR + len(data)] = data

    mbr = bytearray(SECTOR)
    mbr[446:462] = struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff\xff\xff", 1, DISK_SECTORS - 1)
    mbr[510:] = b"\x55\xaa"
    put(0, mbr)

    entries = bytearray(128 * 128)
    for i, (kind, first, count) in enumerate(((BASIC, FAT_START_LBA, FAT_SECTORS_TOTAL),
                                              (LINUX, LINUX_START, 16 * 2048))):
        entries[i * 128:i * 128 + 56] = struct.pack(
            "<16s16sQQQ", kind.bytes_le, uuid.uuid4().bytes_le, first, first + count - 1, 0)
    disk_id = uuid.uuid4().bytes_le
    for current, backup, table in ((1, DISK_SECTORS - 1, 2), (DISK_SECTORS - 1, 1, DISK_SECTORS - 33)):
        head = bytearray(struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, current,
                                     backup, 34, DISK_SECTORS - 34, disk_id, table, 128, 128,
                                     zlib.crc32(entries)))
        head[16:20] = struct.pack("<I", zlib.crc32(head))
        put(current, head)
        put(table, entries)

    base = FAT_START_LBA
    boot = bytearray(SECTOR)
    boot[0:11] = b"\xeb\x58\x90DERPOS  "
    struct.pack_into("<HBHBHHBHHHII", boot, 11, SECTOR, 1, RESERVED, FATS, 0, 0, 0xF8, 0, 63, 255,
                     base, FAT_SECTORS_TOTAL)
    struct.pack_into("<IHHIHH", boot, 36, FATSZ, 0, 0, 2, 1, 6)
    struct.pack_into("<BBBI11s8s", boot, 64, 0x80, 0, 0x29, 0x1234, b"DERPTEST   ", b"FAT32   ")
    boot[510:] = b"\x55\xaa"
    put(base, boot)
    put(base + 6, boot)
    info = bytearray(SECTOR)
    struct.pack_into("<I", info, 0, 0x41615252)
    struct.pack_into("<III", info, 484, 0x61417272, 0xFFFFFFFF, 0xFFFFFFFF)
    info[510:] = b"\x55\xaa"
    put(base + 1, info)

    big = "".join(f"line {i:04}\n" for i in range(300)).encode()  # spans several clusters
    files = {3: b"Hello from FAT32!\n", 4: big, **{5 + i: data for i, (_, data) in enumerate(extra)}}
    fat = {0: 0x0FFFFFF8, 1: 0x0FFFFFFF, 2: 0x0FFFFFFF}
    nxt = 3
    starts = []
    for data in files.values():
        count = (len(data) + SECTOR - 1) // SECTOR
        starts.append(nxt)
        for i in range(count):
            fat[nxt + i] = nxt + i + 1 if i < count - 1 else 0x0FFFFFFF
            put(base + DATA + nxt + i - 2, data[i * SECTOR:(i + 1) * SECTOR])
        nxt += count
    table = bytearray(FATSZ * SECTOR)
    for c, v in fat.items():
        struct.pack_into("<I", table, c * 4, v)
    for f in range(FATS):
        put(base + RESERVED + f * FATSZ, table)
    short = b"ALONGF~1TXT"
    root = (dirent(b"HELLO   TXT", 0x20, starts[0], len(files[3]))
            + lfn(LONG_NAME, short) + dirent(short, 0x20, starts[1], len(big)))
    for i, (name, data) in enumerate(extra):
        stem, _, suffix = name.upper().partition(".")
        if len(stem) > 8 or len(suffix) > 3 or name != name.upper() or "." in suffix:
            short = f"{stem.replace('.', '')[:6]:<6}~{i + 2}{suffix.replace('.', '')[:3]:<3}".encode()
            root += lfn(name, short) + dirent(short, 0x20, starts[2 + i], len(data))
        else:
            root += dirent(f"{stem:<8.8}{suffix:<3.3}".encode(), 0x20, starts[2 + i], len(data))
    assert len(root) <= SECTOR, "too many files for the one-cluster root directory"
    put(base + DATA, root)
    with open(path, "xb") as f:
        f.write(img)
    print("created", path)


def check(path):
    """Walks the tree and reports cross-links, lost clusters, size mismatches, FAT differences."""
    with open(path, "rb") as f:
        f.seek(FAT_START_LBA * SECTOR)
        vol = f.read(FAT_SECTORS_TOTAL * SECTOR)
    fats = [vol[(RESERVED + i * FATSZ) * SECTOR:(RESERVED + (i + 1) * FATSZ) * SECTOR] for i in range(2)]
    fat = [v & 0x0FFFFFFF for v in struct.unpack(f"<{FATSZ * 128}I", fats[0])]
    errors, used = [], set()
    if fats[0] != fats[1]:
        errors.append("FAT copies differ")

    def chain(c):
        out = []
        while 2 <= c < 0x0FFFFFF8:
            if c in used:
                errors.append(f"cluster {c} cross-linked")
                break
            used.add(c)
            out.append(c)
            c = fat[c]
        if out and c < 0x0FFFFFF8:
            errors.append("chain ends badly")
        return out

    def data(clusters):
        return b"".join(vol[(DATA + c - 2) * SECTOR:(DATA + c - 1) * SECTOR] for c in clusters)

    def walk(clusters, prefix):
        raw = data(clusters)
        for i in range(0, len(raw), 32):
            e = raw[i:i + 32]
            if e[0] == 0:
                break
            if e[0] == 0xE5 or e[11] == 0x0F or e[0] == ord("."):
                continue
            name = prefix + e[:8].decode().rstrip() + "." + e[8:11].decode().rstrip()
            first = struct.unpack_from("<H", e, 20)[0] << 16 | struct.unpack_from("<H", e, 26)[0]
            size = struct.unpack_from("<I", e, 28)[0]
            c = chain(first)
            if e[11] & 0x10:
                print(f"  dir  {name}")
                walk(c, name + "/")
            else:
                if len(c) != (size + SECTOR - 1) // SECTOR:
                    errors.append(f"{name}: size {size} but {len(c)} clusters")
                print(f"  file {name} {size} {data(c)[:size][:40]!r}")

    walk(chain(2), "/")
    lost = [c for c in range(2, len(fat)) if fat[c] and c not in used]
    if lost:
        errors.append(f"lost clusters: {lost[:10]}")
    print("FAT32 check:", errors or "OK")
    return 1 if errors else 0


if __name__ == "__main__":
    if sys.argv[1] == "--check":
        sys.exit(check(sys.argv[2]))
    create(sys.argv[1], [(name, open(source, "rb").read()) for name, source in (a.split("=", 1) for a in sys.argv[2:])])
