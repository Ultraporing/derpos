"""Checks the directory indexes ($I30 B+trees) of an NTFS volume the way chkdsk does, as far as DerpOS can change them.

    python -I ntfs_check.py <image> <partition start sector> <folder> [expected-name ...] [file:name=size[:sha256] ...]

Walks the index of the folder (from the root, "/" separated path, "" for the volume's root) and verifies: update
sequence arrays, the VCN stored in every INDX block, node header sizes, entry lengths and flags, that names sort
strictly (by the volume's $UpCase table) across the whole tree, that every child pointer lands on a block whose bit is
set in $I30's bitmap and that no block is reachable twice or is marked but unreachable, that the allocation's clusters
are marked in $Bitmap, and that every entry points to an in-use MFT record whose $FILE_NAME carries the same name.
With names given, they must all be present. A "file:name=size:sha256" argument also checks that file: its $DATA attribute
(sizes, run list inside $Bitmap and without overlaps, allocated >= size), the sizes in the directory entries, and the
SHA-256 of the content (optional). Exit code 0 only if everything holds.
"""
import struct
import sys


def fail(message):
    print("NTFS CHECK FAILED:", message)
    sys.exit(1)


class Volume:
    def __init__(self, path, start):
        self.f = open(path, "rb")
        self.start = start * 512
        boot = self.read(0, 512)
        self.sector = struct.unpack_from("<H", boot, 11)[0]
        self.cluster = self.sector * boot[13]
        self.total = struct.unpack_from("<Q", boot, 40)[0] * self.sector // self.cluster
        mft_lcn = struct.unpack_from("<Q", boot, 48)[0]
        size = struct.unpack_from("<b", boot, 64)[0]
        self.record = size * self.cluster if size > 0 else 1 << -size
        first = self.read(mft_lcn * self.cluster, self.record)
        self.mft = self.attr_runs(self.fix(first, b"FILE"), 0x80, "")
        self.upcase = None

    def read(self, offset, length):
        self.f.seek(self.start + offset)
        data = self.f.read(length)
        if len(data) != length:
            fail("read beyond the image at %d" % offset)
        return data

    @staticmethod
    def fix(block, magic):
        block = bytearray(block)
        if block[:4] != magic:
            fail("bad magic %r (expected %r)" % (bytes(block[:4]), magic))
        offset, count = struct.unpack_from("<HH", block, 4)
        if count != len(block) // 512 + 1:
            fail("update sequence count %d for a %d byte block" % (count, len(block)))
        seq = block[offset:offset + 2]
        for i in range(1, count):
            at = i * 512 - 2
            if block[at:at + 2] != seq:
                fail("update sequence mismatch in sector %d" % i)
            block[at:at + 2] = block[offset + 2 * i:offset + 2 * i + 2]
        return block

    def attrs(self, record):
        at = struct.unpack_from("<H", record, 0x14)[0]
        used = struct.unpack_from("<I", record, 0x18)[0]
        if used > len(record) or struct.unpack_from("<I", record, 0x1C)[0] > len(record):
            fail("record sizes")
        last = 0
        while True:
            kind = struct.unpack_from("<I", record, at)[0]
            if kind == 0xFFFFFFFF:
                break
            length = struct.unpack_from("<I", record, at + 4)[0]
            if length < 0x18 or length % 8 or at + length > used:
                fail("attribute length %d at %d" % (length, at))
            if kind < last:
                fail("attributes not sorted by type (0x%x after 0x%x)" % (kind, last))
            last = kind
            nlen, noff = record[at + 9], struct.unpack_from("<H", record, at + 10)[0]
            name = record[at + noff:at + noff + 2 * nlen].decode("utf-16-le")
            yield kind, name, record[at:at + length]
            at += length
        if at + 8 != used:
            fail("record used size %d, attributes end at %d" % (used, at + 8))

    def decode_runs(self, attr):
        offset = struct.unpack_from("<H", attr, 0x20)[0]
        runs, vcn, lcn, at = [], 0, 0, offset
        while attr[at] != 0:
            ls, os_ = attr[at] & 15, attr[at] >> 4
            count = int.from_bytes(attr[at + 1:at + 1 + ls], "little")
            delta = int.from_bytes(attr[at + 1 + ls:at + 1 + ls + os_], "little", signed=True) if os_ else None
            at += 1 + ls + os_
            if delta is not None:
                lcn += delta
                if lcn < 0 or lcn + count > self.total:
                    fail("run outside the volume: lcn %d count %d" % (lcn, count))
            runs.append((vcn, count, lcn if delta is not None else None))
            vcn += count
        last = struct.unpack_from("<Q", attr, 0x18)[0]
        if vcn != last + 1:
            fail("runlist covers %d clusters, last VCN says %d" % (vcn, last + 1))
        return runs

    def attr_runs(self, record, kind, name):
        for k, n, a in self.attrs(record):
            if k == kind and n == name:
                return self.decode_runs(a)
        return None

    def read_runs(self, runs, size):
        out = bytearray()
        for vcn, count, lcn in runs:
            out += self.read(lcn * self.cluster, count * self.cluster) if lcn is not None else bytes(count * self.cluster)
        return bytes(out[:size])

    def mft_record(self, number):
        data = self.read_runs(self.mft, (number + 1) * self.record)[number * self.record:]
        return self.fix(data[:self.record], b"FILE")

    def attr_data(self, record, kind, name):
        for k, n, a in self.attrs(record):
            if k == kind and n == name:
                if a[8] == 0:
                    off, length = struct.unpack_from("<HI", a, 0x14)[0], struct.unpack_from("<I", a, 0x10)[0]
                    return bytes(a[off:off + length]), None
                size = struct.unpack_from("<Q", a, 0x30)[0]
                return self.read_runs(self.decode_runs(a), size), a
        return None, None

    def collate_key(self, name):
        if self.upcase is None:
            data, _ = self.attr_data(self.mft_record(10), 0x80, "")
            self.upcase = struct.unpack("<%dH" % (len(data) // 2), data)
        up = self.upcase
        return [up[u] if u < len(up) else u for u in struct.unpack("<%dH" % (len(name) // 2), name)]


def entries_of(node, label):
    """The entries of an index node, node = bytes from the node header on."""
    first, end, alloc, flags = struct.unpack_from("<IIII", node, 0)
    if first < 16 or first % 8 or end > len(node) or first > end or end > alloc:
        fail("%s: node header first %d end %d allocated %d" % (label, first, end, alloc))
    at, out = first, []
    while True:
        if at + 16 > end:
            fail("%s: entry runs out of the node" % label)
        ref, length, key_len, eflags = struct.unpack_from("<QHHB", node, at)
        if length < 16 or length % 8 or at + length > end:
            fail("%s: entry length %d at %d" % (label, length, at))
        child = None
        if eflags & 1:
            if length < 24:
                fail("%s: entry with a child pointer but length %d" % (label, length))
            child = struct.unpack_from("<Q", node, at + length - 8)[0]
        if eflags & 2:
            out.append((None, ref, child, None))
            at += length
            break
        if key_len < 0x42 or 16 + key_len > length - (8 if child is not None else 0):
            fail("%s: key length %d in an entry of %d" % (label, key_len, length))
        key = node[at + 16:at + 16 + key_len]
        nlen = key[0x40]
        if 0x42 + 2 * nlen > key_len:
            fail("%s: name does not fit its key" % label)
        out.append((bytes(key[0x42:0x42 + 2 * nlen]), ref, child, struct.unpack_from('<QQ', key, 0x28)))
        at += length
    if at != end:
        fail("%s: entries end at %d, node says %d" % (label, at, end))
    if (flags & 1) != any(c is not None for _, _, c, _ in out):
        fail("%s: node flag %d does not match the child pointers" % (label, flags))
    return out, flags


def check_dir(vol, number, expected):
    record = vol.mft_record(number)
    root, _ = vol.attr_data(record, 0x90, "$I30")
    if root is None:
        fail("not a directory")
    block_size = struct.unpack_from("<I", root, 8)[0]
    unit = vol.cluster if block_size >= vol.cluster else 512
    alloc_data, alloc_attr = vol.attr_data(record, 0xA0, "$I30")
    bitmap, _ = vol.attr_data(record, 0xB0, "$I30")
    if alloc_attr is not None:
        a_alloc, a_size, a_init = struct.unpack_from("<QQQ", alloc_attr, 0x28)
        if a_size != a_init or a_size % block_size or a_alloc < a_size or a_alloc % vol.cluster:
            fail("index allocation sizes %d %d %d" % (a_alloc, a_size, a_init))
        # the clusters are marked as used in $Bitmap
        bits, _ = vol.attr_data(vol.mft_record(6), 0x80, "")
        for _, count, lcn in vol.decode_runs(alloc_attr):
            for c in range(lcn, lcn + count):
                if not bits[c // 8] >> (c % 8) & 1:
                    fail("index cluster %d is not marked in $Bitmap" % c)
        if bitmap is None:
            fail("index allocation without a bitmap")
    elif bitmap is not None:
        fail("bitmap without an index allocation")
    names, seen, total_blocks = [], set(), (len(alloc_data) // block_size if alloc_data else 0)
    previous = [None]
    deepest = [0]

    def visit(entries, label, depth):
        if depth > 12:
            fail("tree too deep")
        deepest[0] = max(deepest[0], depth)
        for key, ref, child, sizes in entries:
            if child is not None:
                descend(child, depth + 1)
            if key is not None:
                k = vol.collate_key(key)
                if previous[0] is not None and not previous[0] < k:
                    fail("%s: names out of order near %r" % (label, key.decode("utf-16-le")))
                previous[0] = k
                names.append((key.decode("utf-16-le"), ref & 0xFFFFFFFFFFFF, sizes))

    def descend(vcn, depth):
        offset = vcn * unit
        if offset % block_size or offset + block_size > len(alloc_data):
            fail("child pointer %d outside the index allocation" % vcn)
        block = offset // block_size
        if block in seen:
            fail("block %d reachable twice" % block)
        seen.add(block)
        if not bitmap[block // 8] >> (block % 8) & 1:
            fail("block %d is reachable but not marked in the bitmap" % block)
        data = Volume.fix(alloc_data[offset:offset + block_size], b"INDX")
        if struct.unpack_from("<Q", data, 0x10)[0] != vcn:
            fail("block %d stores VCN %d, pointer says %d" % (block, struct.unpack_from("<Q", data, 0x10)[0], vcn))
        entries, _ = entries_of(bytes(data[0x18:]), "block %d" % block)
        visit(entries, "block %d" % block, depth)

    entries, rflags = entries_of(root[16:], "root")
    if bool(rflags & 1) != (alloc_attr is not None and any(c is not None for _, _, c, _ in entries)):
        fail("root large-index flag %d" % rflags)
    visit(entries, "root", 0)
    for block in range(total_blocks):
        if bitmap[block // 8] >> (block % 8) & 1 and block not in seen:
            fail("block %d is marked in the bitmap but not reachable" % block)
    # every entry refers to a record that is in use and has the same name
    for name, ref, _ in names:
        rec = vol.mft_record(ref)
        if not struct.unpack_from("<H", rec, 0x16)[0] & 1:
            fail("%s: record %d not in use" % (name, ref))
        def names_of(rec):
            for k, _, a in vol.attrs(rec):
                if k == 0x30 and a[8] == 0:
                    yield a[0x18 + 0x42:0x18 + 0x42 + 2 * a[0x18 + 0x40]].decode("utf-16-le")

        if name not in set(names_of(rec)):
            fail("%s: record %d has no $FILE_NAME with this name" % (name, ref))
    found = {n for n, _, _ in names}
    for want in expected:
        if not want.startswith("file:") and want not in found:
            fail("missing entry %r" % want)
    for want in expected:
        if want.startswith("file:"):
            check_file(vol, names, want[5:])
    print("NTFS CHECK OK: %d entries, %d blocks in use of %d, %d levels of blocks" % (len(names), len(seen), total_blocks, deepest[0]))
    return names


def check_file(vol, names, spec):
    import hashlib
    name, _, rest = spec.partition("=")
    size, _, digest = rest.partition(":")
    size = int(size)
    entry = [(r, s) for n, r, s in names if n == name]
    if not entry:
        fail("%s: no entry" % name)
    ref, (entry_alloc, entry_size) = entry[0]
    if entry_size != size:
        fail("%s: directory entry says size %d, expected %d" % (name, entry_size, size))
    record = vol.mft_record(ref)
    attr = [a for k, n, a in vol.attrs(record) if k == 0x80 and n == ""]
    if len(attr) != 1:
        fail("%s: %d unnamed $DATA attributes" % (name, len(attr)))
    a = attr[0]
    if a[8] == 0:
        value_len = struct.unpack_from("<I", a, 0x10)[0]
        if value_len != size or entry_alloc != 0:
            fail("%s: resident value of %d bytes, entry allocated %d" % (name, value_len, entry_alloc))
        data = vol.attr_data(record, 0x80, "")[0]
    else:
        alloc, dsize, init = struct.unpack_from("<QQQ", a, 0x28)
        if dsize != size or init != size or alloc < size or alloc % vol.cluster or entry_alloc != alloc:
            fail("%s: alloc %d size %d init %d (entry alloc %d), expected size %d" % (name, alloc, dsize, init, entry_alloc, size))
        runs = vol.decode_runs(a)
        bits, _ = vol.attr_data(vol.mft_record(6), 0x80, "")
        covered, used = 0, set()
        for vcn, count, lcn in runs:
            if vcn != covered:
                fail("%s: run list not contiguous" % name)
            covered += count
            if lcn is None:
                continue
            for c in range(lcn, lcn + count):
                if c in used:
                    fail("%s: cluster %d used twice" % (name, c))
                used.add(c)
                if not bits[c // 8] >> (c % 8) & 1:
                    fail("%s: cluster %d not marked in $Bitmap" % (name, c))
        if covered * vol.cluster != alloc:
            fail("%s: runs cover %d bytes, allocated %d" % (name, covered * vol.cluster, alloc))
        data = vol.read_runs(runs, size)
    if len(data) != size:
        fail("%s: content has %d bytes, expected %d" % (name, len(data), size))
    if digest and hashlib.sha256(data).hexdigest() != digest:
        fail("%s: content differs" % name)
    print("NTFS FILE OK: %s, %d bytes" % (name, size))


def main():
    image, start, folder = sys.argv[1], int(sys.argv[2]), sys.argv[3]
    vol = Volume(image, start)
    number = 5
    for part in [p for p in folder.split("/") if p]:
        record = vol.mft_record(number)
        found = None
        # a small directory walk through the index to find the name
        root, _ = vol.attr_data(record, 0x90, "$I30")
        data, _ = vol.attr_data(record, 0xA0, "$I30")
        bs = struct.unpack_from("<I", root, 8)[0]
        nodes = [bytes(root[16:])]
        if data:
            for off in range(0, len(data), bs):
                blk = data[off:off + bs]
                if blk[:4] == b"INDX":
                    nodes.append(bytes(Volume.fix(blk, b"INDX")[0x18:]))
        for node in nodes:
            try:
                entries, _ = entries_of(node, "walk")
            except SystemExit:
                continue
            for key, ref, _, _ in entries:
                if key is not None and key.decode("utf-16-le").lower() == part.lower():
                    found = ref & 0xFFFFFFFFFFFF
        if found is None:
            fail("folder %r not found" % part)
        number = found
    check_dir(vol, number, sys.argv[4:])


if __name__ == "__main__":
    main()
