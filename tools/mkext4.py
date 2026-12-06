"""Writes a small ext4 filesystem into partition 2 of a disk made by mkdisk.py.

    python tools/mkext4.py build/disk.img

Test helper only: it is written from the same documentation as the ext4 driver, so a
test with it proves self-consistency, not compatibility. Also test with an image
made by mkfs.ext4.  Layout: 4 KiB blocks, one group, 64bit + extents + flex_bg,
64-byte descriptors, 256-byte inodes, no checksums.
"""
import struct
import sys

SECTOR = 512
PART_START = 2048 + 64 * 2048          # partition 2 of mkdisk.py
PART_SECTORS = 16 * 2048
BS = 4096
BLOCKS = PART_SECTORS * SECTOR // BS   # 4096
INODES = 512
INODE_SIZE = 256
TABLE = 4                               # inode table blocks 4..35
FIRST_DATA = 40

img = bytearray(BLOCKS * BS)
inodes = {}
next_block = FIRST_DATA
next_inode = 12


def alloc(n):
    global next_block
    b = next_block
    next_block += n
    return b


def put_block(b, data):
    img[b * BS:b * BS + len(data)] = data


def extent_header(entries, depth, maximum=4):
    return struct.pack("<HHHHI", 0xF30A, entries, maximum, depth, 0)


def leaf(lblock, length, start):
    return struct.pack("<IHHI", lblock, length, start >> 32, start & 0xFFFFFFFF)


def inode(mode, size, i_block, flags=0x80000, links=1):
    raw = bytearray(INODE_SIZE)
    struct.pack_into("<HHI", raw, 0, mode, 0, size & 0xFFFFFFFF)
    struct.pack_into("<H", raw, 0x1A, links)
    struct.pack_into("<I", raw, 0x20, flags)
    raw[0x28:0x28 + len(i_block)] = i_block
    struct.pack_into("<I", raw, 0x6C, size >> 32)
    struct.pack_into("<H", raw, 0x80, 32)  # i_extra_isize
    return raw


def new_ino():
    global next_inode
    n = next_inode
    next_inode += 1
    return n


def file_extents(data, pieces=1):
    """Stores data in `pieces` separate runs (gaps between them) and returns i_block."""
    nblocks = (len(data) + BS - 1) // BS
    runs, lb = [], 0
    per = max(1, (nblocks + pieces - 1) // pieces)
    while lb < nblocks:
        n = min(per, nblocks - lb)
        start = alloc(n + 1)  # +1 leaves a gap so runs are not contiguous
        for i in range(n):
            put_block(start + i, data[(lb + i) * BS:(lb + i + 1) * BS])
        runs.append(leaf(lb, n, start))
        lb += n
    if len(runs) <= 4:
        return extent_header(len(runs), 0) + b"".join(runs)
    node = alloc(1)  # depth 1: index in the inode, leaves in one block
    put_block(node, extent_header(len(runs), 0, (BS - 12) // 12) + b"".join(runs))
    return extent_header(1, 1) + struct.pack("<IIHH", 0, node, 0, 0)


def file_blockmap(data):
    """Legacy ext2/3 block map with a single indirect block."""
    nblocks = (len(data) + BS - 1) // BS
    blocks = []
    for i in range(nblocks):
        b = alloc(1)
        put_block(b, data[i * BS:(i + 1) * BS])
        blocks.append(b)
    ptrs = blocks[:12] + [0, 0, 0]
    if nblocks > 12:
        ind = alloc(1)
        put_block(ind, struct.pack(f"<{nblocks - 12}I", *blocks[12:]))
        ptrs[12] = ind
    return struct.pack("<15I", *ptrs)


def dir_data(entries):
    """entries: list of (inode, type, name bytes). Splits into blocks."""
    blocks, cur = [], []
    for e in entries:
        need = (8 + len(e[2]) + 3) & ~3
        if sum((8 + len(x[2]) + 3) & ~3 for x in cur) + need > BS:
            blocks.append(cur)
            cur = []
        cur.append(e)
    blocks.append(cur)
    out = b""
    for blk in blocks:
        data = b""
        for i, (ino, typ, name) in enumerate(blk):
            rec = (8 + len(name) + 3) & ~3
            if i == len(blk) - 1:
                rec = BS - len(data)
            data += struct.pack("<IHBB", ino, rec, len(name), typ) + name + b"\0" * (rec - 8 - len(name))
        out += data
    return out


def add_file(data, pieces=1, blockmap=False):
    ino = new_ino()
    if blockmap:
        inodes[ino] = inode(0o100644, len(data), file_extents(b"") if False else file_blockmap(data), flags=0)
    else:
        inodes[ino] = inode(0o100644, len(data), file_extents(data, pieces))
    return ino


def add_dir(ino, parent, children):
    data = dir_data([(ino, 2, b"."), (parent, 2, b"..")] + children)
    inodes[ino] = inode(0o40755, len(data), file_extents(data), links=2)


def main(path):
    with open(path, "r+b") as f:
        f.seek(PART_START * SECTOR)
        if f.read(4) == b"":
            sys.exit("disk too small")

    hello = add_file(b"Hello from ext4!\n")
    deep = add_file(b"deep file\n")
    big = bytes((i * 7 + i // 4096) & 0xFF for i in range(5 * 65536 + 123))  # 320 KiB
    big_ino = add_file(big, pieces=6)   # 6 runs -> depth-1 extent tree
    legacy = add_file(b"".join(b"legacy %05d\n" % i for i in range(5000)), blockmap=True)
    umlaut = add_file("Grüße aus ext4\n".encode())
    empty = add_file(b"")
    link = new_ino()
    inodes[link] = inode(0o120777, len(b"dir/sub/deep.txt"), b"dir/sub/deep.txt", flags=0)

    many, sub, d = new_ino(), new_ino(), new_ino()
    files = [(add_file(b"file %d\n" % i), 1, b"f%03d.txt" % i) for i in range(300)]
    add_dir(many, 2, files)
    add_dir(sub, d, [(deep, 1, b"deep.txt")])
    add_dir(d, 2, [(sub, 2, b"sub")])
    add_dir(2, 2, [(hello, 1, b"hello.txt"), (d, 2, b"dir"), (big_ino, 1, b"big.bin"),
                   (legacy, 1, b"legacy.txt"), (umlaut, 1, "Grüße.txt".encode()),
                   (empty, 1, b"empty"), (link, 7, b"link"), (many, 2, b"many"),
                   (hello, 1, b"A long name with spaces.txt")])
    assert next_inode <= INODES and next_block <= BLOCKS

    for ino, raw in inodes.items():
        off = TABLE * BS + (ino - 1) * INODE_SIZE
        img[off:off + INODE_SIZE] = raw

    sb = bytearray(1024)
    struct.pack_into("<IIIII", sb, 0x00, INODES, BLOCKS, 0, BLOCKS - next_block, INODES - next_inode)
    struct.pack_into("<IIIII", sb, 0x14, 0, 2, 2, 32768, 32768)
    struct.pack_into("<I", sb, 0x28, INODES)
    struct.pack_into("<HHH", sb, 0x38, 0xEF53, 1, 1)
    struct.pack_into("<I", sb, 0x4C, 1)                     # rev_level
    struct.pack_into("<IH", sb, 0x54, 11, INODE_SIZE)       # first_ino, inode_size
    struct.pack_into("<III", sb, 0x5C, 0, 0x2C2, 0x1)       # compat, incompat, ro_compat
    struct.pack_into("<H", sb, 0xFE, 64)                    # desc_size
    img[1024:2048] = sb

    gd = bytearray(64)
    struct.pack_into("<III", gd, 0, 2, 3, TABLE)
    put_block(1, gd)
    bitmap = bytearray(BS)
    for b in range(next_block):
        bitmap[b // 8] |= 1 << (b % 8)
    put_block(2, bitmap)
    ibitmap = bytearray(BS)
    for i in range(next_inode - 1):
        ibitmap[i // 8] |= 1 << (i % 8)
    put_block(3, ibitmap)

    with open(path, "r+b") as f:
        f.seek(PART_START * SECTOR)
        f.write(img)
    print("ext4 written; big.bin sum", sum(big) & 0xFFFFFFFF, "legacy.txt size", 12 * 5000)


if __name__ == "__main__":
    main(sys.argv[1])
