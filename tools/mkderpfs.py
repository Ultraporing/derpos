"""DerpFS host tool: format a partition of a GPT disk image, list, extract, check.

    python tools/mkderpfs.py format IMG PART [--set-type] [--label L] [--add HOSTFILE=/path ...]
    python tools/mkderpfs.py ls     IMG PART [/path]       recursive listing
    python tools/mkderpfs.py get    IMG PART /path OUT     extract a file
    python tools/mkderpfs.py sum    IMG PART /path         size and byte sum, like the kernel's 'sum'
    python tools/mkderpfs.py check  IMG PART [-v]          verify checksums and all invariants

PART is the GPT entry number (1-based), as in d0p<PART>. This is an independent
implementation of docs/derpfs.md; 'check' exits with 1 if anything is wrong.
"""
import os
import struct
import sys
import uuid
import zlib

BS = 4096
MAGIC = 0x46505244
FS_MAGIC = b"DerpFS\0\0"
BITS = (BS - 32) * 8
DERPFS_GUID = uuid.UUID("2B19E5D2-438F-4091-BCD7-4EAB682C685D")
T_SUPER, T_NODE, T_BITMAP = 1, 2, 3
INODE, DIRENT, INLINE, EXTENT = 1, 2, 3, 4
ROOT = 256
INLINE_MAX = 1024
MAX_EXTENT = 256
MAX_VALUE = 1100
MAX_HEIGHT = 8
MAX_PTRS = (BS - 32) // 32

_T = []
for _i in range(256):
    _c = _i
    for _ in range(8):
        _c = (_c >> 1) ^ 0x82F63B78 if _c & 1 else _c >> 1
    _T.append(_c)


def crc32c(data, crc=0):
    crc ^= 0xFFFFFFFF
    t = _T
    for b in data:
        crc = t[(crc ^ b) & 0xFF] ^ (crc >> 8)
    return crc ^ 0xFFFFFFFF


assert crc32c(b"123456789") == 0xE3069283


def fnv(name):
    h = 0xCBF29CE484222325
    for b in name:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h & 0x00FFFFFFFFFFFFF8


def key_x(t, off):
    return t << 56 | off


def seal(block, blockno, gen, typ, level=0, nitems=0):
    """Fills in the header of a 4096-byte bytearray and its checksum."""
    struct.pack_into("<IIQQBBHI", block, 0, MAGIC, 0, blockno, gen, typ, level, nitems, 0)
    struct.pack_into("<I", block, 4, crc32c(block))
    return block


def verify(block, blockno, typ):
    """Returns (gen, level, nitems) or an error string."""
    if len(block) != BS:
        return "short block"
    magic, crc, no, gen, t, level, n, _ = struct.unpack_from("<IIQQBBHI", block, 0)
    if magic != MAGIC:
        return "bad magic"
    b = bytearray(block)
    b[4:8] = b"\0\0\0\0"
    if crc32c(b) != crc:
        return "bad checksum"
    if no != blockno:
        return f"block number {no}, expected {blockno}"
    if t != typ:
        return f"type {t}, expected {typ}"
    return gen, level, n


class Image:
    def __init__(self, path, part, write=False):
        self.f = open(path, "r+b" if write else "rb")
        self.path = path
        self.f.seek(512)
        hdr = self.f.read(92)
        if hdr[:8] != b"EFI PART":
            sys.exit("no GPT")
        self.table, self.count, self.esize = struct.unpack_from("<QII", hdr, 72)
        if not 1 <= part <= self.count:
            sys.exit("no such partition")
        self.part = part
        self.f.seek(self.table * 512 + (part - 1) * self.esize)
        e = self.f.read(self.esize)
        first, last = struct.unpack_from("<QQ", e, 32)
        if e[:16] == bytes(16) or last < first:
            sys.exit("partition entry is empty")
        self.start, self.sectors = first, last - first + 1
        self.type = uuid.UUID(bytes_le=e[:16])

    def read(self, block, count=1):
        if block + count > (self.sectors - 1) // 8:
            raise ValueError(f"block {block}+{count} outside the volume")
        self.f.seek(self.start * 512 + block * BS)
        return self.f.read(count * BS)

    def write(self, block, data):
        self.f.seek(self.start * 512 + block * BS)
        self.f.write(data)

    def set_type(self):
        """Sets this partition's GPT type to DerpFS in both tables and fixes all CRCs."""
        f = self.f
        f.seek(512)
        primary = bytearray(f.read(512))
        backup_lba = struct.unpack_from("<Q", primary, 32)[0]
        for hdr_lba in (1, backup_lba):
            f.seek(hdr_lba * 512)
            h = bytearray(f.read(512))
            hsize = struct.unpack_from("<I", h, 12)[0]
            table, count, esize = struct.unpack_from("<QII", h, 72)
            f.seek(table * 512)
            entries = bytearray(f.read(count * esize))
            off = (self.part - 1) * esize
            entries[off:off + 16] = DERPFS_GUID.bytes_le
            f.seek(table * 512)
            f.write(entries)
            struct.pack_into("<I", h, 88, zlib.crc32(entries))
            struct.pack_into("<I", h, 16, 0)
            struct.pack_into("<I", h, 16, zlib.crc32(bytes(h[:hsize])))
            f.seek(hdr_lba * 512)
            f.write(h)


# ---------------------------------------------------------------- format

def build_leaves(items):
    """Packs sorted (oid, x, value) items into full leaves."""
    leaves, cur, used = [], [], 0
    for it in items:
        size = 18 + len(it[2])
        if used + size > BS - 32:
            leaves.append(cur)
            cur, used = [], 0
        cur.append(it)
        used += size
    leaves.append(cur)
    return leaves


def fmt(img, label, adds, set_type):
    total = (img.sectors - 1) // 8
    nb = (total + BITS - 1) // BITS
    fixed = 16 + 2 * nb
    if total < fixed + 32:
        sys.exit("partition too small")
    if set_type:
        img.set_type()
    used = set(range(fixed))
    nxt = [fixed]

    def alloc(n):
        s = nxt[0]
        nxt[0] += n
        if nxt[0] > total:
            sys.exit("disk full")
        used.update(range(s, s + n))
        return s

    items = []
    oid = [ROOT + 1]
    dirs = {"/": ROOT}

    def inode(o, kind, size, parent):
        items.append((o, key_x(INODE, 0), struct.pack("<HHIQQQQQ", kind, 0, 1, size, parent, 0, 0, 1)))

    def dirent(d, name, child, kind):
        nm = name.encode()
        h = fnv(nm)
        taken = {x for (o, x, _) in items if o == d and h <= x - key_x(DIRENT, 0) < h + 8}
        p = next(i for i in range(8) if key_x(DIRENT, h + i) not in taken)
        items.append((d, key_x(DIRENT, h + p), struct.pack("<QBB", child, kind, len(nm)) + nm))

    def mkdirs(path):
        if path in dirs:
            return dirs[path]
        parent, name = path.rsplit("/", 1)
        pd = mkdirs(parent or "/")
        o = oid[0]
        oid[0] += 1
        inode(o, 2, 0, pd)
        dirent(pd, name, o, 2)
        dirs[path] = o
        return o

    inode(ROOT, 2, 0, ROOT)
    for spec in adds:
        host, dest = spec.split("=", 1)
        data = open(host, "rb").read()
        parent, name = dest.rsplit("/", 1)
        pd = mkdirs(parent or "/")
        o = oid[0]
        oid[0] += 1
        inode(o, 1, len(data), pd)
        dirent(pd, name, o, 1)
        if 0 < len(data) <= INLINE_MAX:
            items.append((o, key_x(INLINE, 0), data))
        off = 0
        while len(data) > INLINE_MAX and off < len(data):
            n = min(MAX_EXTENT, (len(data) - off + BS - 1) // BS)
            chunk = data[off:off + n * BS].ljust(n * BS, b"\0")
            s = alloc(n)
            img.write(s, chunk)
            items.append((o, key_x(EXTENT, off), struct.pack("<QII", s, n, crc32c(chunk))))
            off += n * BS
    items.sort(key=lambda it: (it[0], it[1]))

    # Bulk-load the tree bottom-up.
    level_nodes = []
    for leaf in build_leaves(items):
        b = bytearray(BS)
        pos = 32
        for o, x, v in leaf:
            struct.pack_into("<QQH", b, pos, o, x, len(v))
            b[pos + 18:pos + 18 + len(v)] = v
            pos += 18 + len(v)
        blk = alloc(1)
        img.write(blk, seal(b, blk, 1, T_NODE, 0, len(leaf)))
        level_nodes.append(((leaf[0][0], leaf[0][1]) if leaf else (0, 0), blk))
    level, height = 0, 1
    while len(level_nodes) > 1:
        level += 1
        height += 1
        up = []
        for i in range(0, len(level_nodes), MAX_PTRS):
            group = level_nodes[i:i + MAX_PTRS]
            b = bytearray(BS)
            for j, ((o, x), child) in enumerate(group):
                struct.pack_into("<QQQQ", b, 32 + j * 32, o, x, child, 1)
            blk = alloc(1)
            img.write(blk, seal(b, blk, 1, T_NODE, level, len(group)))
            up.append((group[0][0], blk))
        level_nodes = up
    root = level_nodes[0][1]

    bits = bytearray(nb * (BS - 32))
    for blk in used:
        bits[blk // 8] |= 1 << (blk % 8)
    crcs = []
    for i in range(nb):
        b = bytearray(BS)
        b[32:] = bits[i * (BS - 32):(i + 1) * (BS - 32)]
        seal(b, 16 + i, 1, T_BITMAP)
        img.write(16 + i, b)
        crcs.append(struct.unpack_from("<I", b, 4)[0])
    summary = crc32c(struct.pack(f"<{nb}I", *crcs))

    img.write(0, bytes(16 * BS))
    img.f.seek((img.start + img.sectors - 1) * 512)
    img.f.write(bytes(512))
    sb = bytearray(BS)
    struct.pack_into("<8sIIQQQIIQQIIQQ16s32s", sb, 32, FS_MAGIC, 1, BS, total, 16, 16 + nb, nb, 0,
                     root, 1, height, summary, oid[0], len(used), uuid.uuid4().bytes,
                     label.encode()[:32])
    img.write(1, seal(sb, 1, 1, T_SUPER))
    print(f"formatted d?p{img.part}: {total} blocks, {len(items)} items, height {height}, "
          f"{len(used)} blocks used")


# ---------------------------------------------------------------- reading

class FS:
    def __init__(self, img):
        self.img = img
        self.sbs = []
        for slot in (0, 1):
            raw = img.read(1 + slot)
            if raw[:4] != struct.pack("<I", MAGIC):
                continue
            r = verify(raw, 1 + slot, T_SUPER)
            if isinstance(r, str):
                print(f"superblock slot {slot}: {r}")
                continue
            f = struct.unpack_from("<8sIIQQQIIQQIIQQ16s32s", raw, 32)
            sb = dict(gen=r[0], magic=f[0], version=f[1], bs=f[2], total=f[3], area=(f[4], f[5]),
                      nb=f[6], slot=f[7], root=f[8], root_gen=f[9], height=f[10], summary=f[11],
                      next_oid=f[12], used=f[13], label=f[15].rstrip(b"\0"))
            nb = (sb["total"] + BITS - 1) // BITS
            if (sb["magic"] != FS_MAGIC or sb["version"] != 1 or sb["bs"] != BS or sb["slot"] != slot
                    or sb["total"] > (img.sectors - 1) // 8 or sb["nb"] != nb
                    or sb["area"] != (16, 16 + nb) or not 1 <= sb["height"] <= MAX_HEIGHT):
                print(f"superblock slot {slot}: bad fields")
                continue
            self.sbs.append(sb)
        if not self.sbs:
            sys.exit("no valid DerpFS superblock")
        self.sbs.sort(key=lambda s: -s["gen"])
        self.use(self.sbs[0])

    def use(self, sb):
        self.sb = sb

    def node(self, blk, gen, level):
        raw = self.img.read(blk)
        r = verify(raw, blk, T_NODE)
        if isinstance(r, str):
            raise ValueError(f"node {blk}: {r}")
        if r[0] != gen or r[1] != level:
            raise ValueError(f"node {blk}: gen/level {r[0]}/{r[1]}, expected {gen}/{level}")
        return raw, r[2]

    def items(self, errors=None, visit=None):
        """Yields all (oid, x, value) in order, checking the tree structure."""
        sb = self.sb
        stack = [(sb["root"], sb["root_gen"], sb["height"] - 1, None, None)]
        out = []

        def walk(blk, gen, level, lo, hi, depth):
            raw, n = self.node(blk, gen, level)
            if gen > sb["gen"]:
                raise ValueError(f"node {blk}: generation {gen} newer than superblock")
            if visit:
                visit(blk, level)
            if level == 0:
                pos, prev = 32, None
                for _ in range(n):
                    if pos + 18 > BS:
                        raise ValueError(f"leaf {blk}: record past end")
                    o, x, ln = struct.unpack_from("<QQH", raw, pos)
                    if ln > MAX_VALUE or pos + 18 + ln > BS:
                        raise ValueError(f"leaf {blk}: bad value length")
                    k = (o, x)
                    if prev is not None and k <= prev:
                        raise ValueError(f"leaf {blk}: keys out of order")
                    if (lo is not None and k < lo) or (hi is not None and k >= hi):
                        raise ValueError(f"leaf {blk}: key {k} outside parent bounds")
                    prev = k
                    out.append((o, x, bytes(raw[pos + 18:pos + 18 + ln])))
                    pos += 18 + ln
                if n == 0 and depth > 0:
                    raise ValueError(f"leaf {blk}: empty non-root leaf")
                return
            if not 1 <= n <= MAX_PTRS:
                raise ValueError(f"node {blk}: {n} entries")
            ents = [struct.unpack_from("<QQQQ", raw, 32 + i * 32) for i in range(n)]
            for i, (o, x, child, cgen) in enumerate(ents):
                k = (o, x)
                if i and k <= (ents[i - 1][0], ents[i - 1][1]):
                    raise ValueError(f"node {blk}: keys out of order")
                if (lo is not None and k < lo) or (hi is not None and k >= hi):
                    raise ValueError(f"node {blk}: key outside parent bounds")
                nhi = (ents[i + 1][0], ents[i + 1][1]) if i + 1 < n else hi
                walk(child, cgen, level - 1, k, nhi, depth + 1)

        walk(*stack[0][:3], None, None, 0)
        return out

    def tables(self):
        inodes, dirents, data = {}, {}, {}
        for o, x, v in self.items():
            t, off = x >> 56, x & ((1 << 56) - 1)
            if t == INODE:
                inodes[o] = struct.unpack("<HHIQQQQQ", v)
            elif t == DIRENT:
                child, kind, n = struct.unpack_from("<QBB", v)
                dirents.setdefault(o, []).append((v[10:10 + n], child, kind, off, len(v) == 10 + n))
            elif t in (INLINE, EXTENT):
                data.setdefault(o, []).append((t, off, v))
        return inodes, dirents, data

    def content(self, oid, size, data, errors=None):
        buf = bytearray(((size + BS - 1) // BS) * BS)
        blocks = []
        end = 0
        for t, off, v in data.get(oid, []):
            if t == INLINE:
                if len(v) != size or size > INLINE_MAX:
                    raise ValueError(f"oid {oid}: inline length {len(v)} vs size {size}")
                buf[:size] = v
                end = len(buf)
                continue
            blk, n, crc = struct.unpack("<QII", v)
            if off % BS or off != end or not 1 <= n <= MAX_EXTENT or off + n * BS > len(buf):
                raise ValueError(f"oid {oid}: bad extent at {off} ({n} blocks)")
            raw = self.img.read(blk, n)
            if crc32c(raw) != crc:
                raise ValueError(f"oid {oid}: data checksum mismatch in extent at {off}")
            if off + n * BS == len(buf) and any(raw[size - off:]):
                raise ValueError(f"oid {oid}: nonzero padding")
            buf[off:off + n * BS] = raw
            blocks.extend(range(blk, blk + n))
            end = off + n * BS
        if end != len(buf):
            raise ValueError(f"oid {oid}: data covers {end} of {len(buf)} bytes")
        return bytes(buf[:size]), blocks

    def lookup(self, path):
        inodes, dirents, data = self.tables()
        cur = ROOT
        for comp in [c for c in path.split("/") if c]:
            hits = [d for d in dirents.get(cur, []) if d[0] == comp.encode()]
            if not hits:
                sys.exit(f"{path}: not found")
            cur = hits[0][1]
        return cur, inodes, dirents, data


def cmd_ls(fs, path):
    oid, inodes, dirents, data = fs.lookup(path)

    def rec(o, prefix):
        for name, child, kind, _, _ in sorted(dirents.get(o, [])):
            ino = inodes.get(child)
            nm = prefix + "/" + name.decode("utf-8", "replace")
            if kind == 2:
                print(f"     <DIR>  {nm}")
                rec(child, nm)
            else:
                print(f"{ino[3] if ino else '?':>10}  {nm}")

    rec(oid, path.rstrip("/"))


def cmd_get(fs, path):
    oid, inodes, dirents, data = fs.lookup(path)
    ino = inodes[oid]
    if ino[0] != 1:
        sys.exit("not a file")
    return fs.content(oid, ino[3], data)[0]


def check_state(fs, sb, verbose):
    fs.use(sb)
    img = fs.img
    errors = []
    stats = dict(nodes=0, leaves=0)
    owner = {}

    def claim(blk, what):
        if blk < 16 + 2 * sb["nb"] or blk >= sb["total"]:
            errors.append(f"{what}: block {blk} outside the allocatable range")
        elif blk in owner:
            errors.append(f"block {blk} used by {owner[blk]} and {what}")
        owner[blk] = what

    def visit(blk, level):
        stats["nodes"] += 1
        if level == 0:
            stats["leaves"] += 1
        claim(blk, f"node@{blk}")

    try:
        items = fs.items(visit=visit)
    except ValueError as e:
        return [f"tree: {e}"], stats
    stats["items"] = len(items)
    inodes, dirents, data = fs.tables()
    for o, x, v in items:
        t = x >> 56
        if t not in (INODE, DIRENT, INLINE, EXTENT):
            errors.append(f"unknown item type {t} at oid {o}")
        if o >= sb["next_oid"]:
            errors.append(f"oid {o} >= next_oid {sb['next_oid']}")
        if t == INODE and len(v) != 48:
            errors.append(f"oid {o}: inode length {len(v)}")
    if ROOT not in inodes or inodes[ROOT][0] != 2:
        errors.append("root directory inode missing")
    refs = {}
    for d, ents in dirents.items():
        if d not in inodes or inodes[d][0] != 2:
            errors.append(f"dirents in non-directory {d}")
        for name, child, kind, off, exact in ents:
            h = fnv(name)
            if not exact or not 1 <= len(name) <= 255 or not h <= off < h + 8:
                errors.append(f"dir {d}: bad dirent {name!r}")
            try:
                name.decode("utf-8")
            except UnicodeDecodeError:
                errors.append(f"dir {d}: name not UTF-8")
            if b"/" in name or name in (b".", b"..") or any(c < 32 for c in name):
                errors.append(f"dir {d}: invalid name {name!r}")
            if len({e[0] for e in ents}) != len(ents):
                errors.append(f"dir {d}: duplicate names")
            refs.setdefault(child, []).append(d)
            ino = inodes.get(child)
            if not ino:
                errors.append(f"dir {d}: {name!r} -> missing inode {child}")
            elif ino[0] != kind or ino[4] != d:
                errors.append(f"dir {d}: {name!r} kind/parent mismatch")
    for o, ino in inodes.items():
        if o != ROOT and len(refs.get(o, [])) != 1:
            errors.append(f"oid {o}: referenced by {len(refs.get(o, []))} dirents")
        if ino[0] == 1:
            try:
                _, blocks = fs.content(o, ino[3], data)
                for b in blocks:
                    claim(b, f"data of oid {o}")
            except ValueError as e:
                errors.append(str(e))
        elif ino[0] == 2:
            if o in data:
                errors.append(f"directory {o} has data")
        else:
            errors.append(f"oid {o}: unknown kind {ino[0]}")
    for o in data:
        if o not in inodes:
            errors.append(f"data items of missing inode {o}")
    stats["files"] = sum(1 for i in inodes.values() if i[0] == 1)
    stats["dirs"] = sum(1 for i in inodes.values() if i[0] == 2)

    # Bitmap of this slot must equal the reachable set.
    nb, slot = sb["nb"], sb["slot"]
    crcs, used = [], set(range(16 + 2 * nb))
    bits = bytearray()
    for i in range(nb):
        blk = sb["area"][slot] + i
        raw = img.read(blk)
        r = verify(raw, blk, T_BITMAP)
        if isinstance(r, str):
            errors.append(f"bitmap block {blk}: {r}")
            return errors, stats
        crcs.append(struct.unpack_from("<I", raw, 4)[0])
        bits += raw[32:]
    if crc32c(struct.pack(f"<{nb}I", *crcs)) != sb["summary"]:
        errors.append("bitmap summary checksum mismatch")
    used |= set(owner)
    marked = {i for i in range(len(bits) * 8) if bits[i // 8] >> (i % 8) & 1}
    if marked != used:
        extra, missing = sorted(marked - used), sorted(used - marked)
        errors.append(f"bitmap mismatch: leaked {extra[:8]}{'...' if len(extra) > 8 else ''} "
                      f"({len(extra)}), unmarked {missing[:8]} ({len(missing)})")
    if len(marked) != sb["used"]:
        errors.append(f"used count {sb['used']} but {len(marked)} bits set")
    stats["used"] = len(marked)
    return errors, stats


def cmd_check(fs, verbose):
    worst = 0
    for idx, sb in enumerate(fs.sbs):
        errors, st = check_state(fs, sb, verbose)
        role = "active" if idx == 0 else "older"
        print(f"slot {sb['slot']} gen {sb['gen']} ({role}): height {sb['height']}, "
              f"{st.get('nodes', 0)} nodes ({st.get('leaves', 0)} leaves), {st.get('items', 0)} items, "
              f"{st.get('files', 0)} files, {st.get('dirs', 0)} dirs, {st.get('used', 0)}/{sb['total']} blocks used")
        if errors and idx > 0 and any("summary" in e or "bitmap block" in e for e in errors):
            print("  older state superseded (its bitmap area was being rewritten): ignored")
            continue
        for e in errors[:30]:
            print("  ERROR", e)
        if errors:
            worst = 1
    print("DerpFS check:", "ERRORS" if worst else "OK")
    return worst


def main():
    a = sys.argv[1:]
    if len(a) < 3:
        sys.exit(__doc__)
    cmd, path, part = a[0], a[1], int(a[2])
    rest = a[3:]
    if cmd == "format":
        label, adds, set_type = "DerpOS", [], False
        i = 0
        while i < len(rest):
            if rest[i] == "--set-type":
                set_type = True
            elif rest[i] == "--label":
                i += 1
                label = rest[i]
            elif rest[i] == "--add":
                i += 1
                adds.append(rest[i])
            else:
                sys.exit(__doc__)
            i += 1
        img = Image(path, part, write=True)
        fmt(img, label, adds, set_type)
        img.f.close()
        return 0
    fs = FS(Image(path, part))
    if cmd == "ls":
        cmd_ls(fs, rest[0] if rest else "/")
    elif cmd == "get":
        open(rest[1], "wb").write(cmd_get(fs, rest[0]))
    elif cmd == "sum":
        d = cmd_get(fs, rest[0])
        print(f"{len(d)} bytes, sum {sum(d) & 0xFFFFFFFF}")
    elif cmd == "check":
        return cmd_check(fs, "-v" in rest)
    else:
        sys.exit(__doc__)
    return 0


if __name__ == "__main__":
    sys.exit(main())
