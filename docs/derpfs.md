# DerpFS

DerpFS is the native filesystem of DerpOS. Its design goals:

- **Crash consistency without fsck.** All metadata lives in a single
  copy-on-write (COW) B+tree. Each operation (write, mkdir, rename, remove) is one
  transaction. A transaction writes only to free blocks, then switches
  atomically to the new state by writing one of two alternating superblocks.
  After a crash, the volume is always in either the old state or the new one.
- **Checksums everywhere.** Every metadata block (superblock, tree node,
  bitmap block) carries a CRC32C over itself, its own block number and the
  generation that wrote it. Parent pointers also store the expected generation
  of the child, which catches lost or misdirected writes. Each data extent
  stores a CRC32C of its blocks.
- **Small and boring.** One tree holds everything. Keys are fixed-size.
  Free space is a bitmap. Files are written as a whole, so no extent is ever
  partially overwritten.

GPT partition type GUID: **`2B19E5D2-438F-4091-BCD7-4EAB682C685D`** ("DerpFS").
Detection does not depend on it: the superblock magic decides.

All integers are little-endian. The block size is 4096 bytes. Block *n* starts
at byte *n*·4096 of the partition.

CRC32C is the Castagnoli CRC (reflected polynomial 0x82F63B78, initial value
and final XOR 0xFFFFFFFF). `crc32c("123456789") = 0xE3069283`.

## Volume layout

| Blocks | Content |
|---|---|
| 0 | reserved, zero |
| 1 | superblock slot 0 |
| 2 | superblock slot 1 |
| 3 – 15 | reserved, zero |
| 16 … 16+B−1 | bitmap area 0 (B blocks) |
| 16+B … 16+2B−1 | bitmap area 1 |
| 16+2B … total−1 | tree nodes and file data, allocated from the bitmap |

- `total = (partition_sectors − 1) / 8`, so the last sector of the partition
  is never used.
- `mkfs` zeroes blocks 0–15 and the last sector, so stale FAT, NTFS or ext4
  signatures cannot match anymore.
- B = ⌈total / 32512⌉.

## Common block header

Every metadata block starts with this 32-byte header:

| Off | Size | Field |
|---|---|---|
| 0 | 4 | magic `DRPF` (0x46505244) |
| 4 | 4 | CRC32C of the whole 4096-byte block, computed with this field set to 0 |
| 8 | 8 | own block number |
| 16 | 8 | generation (the transaction that wrote the block) |
| 24 | 1 | type: 1 = superblock, 2 = tree node, 3 = bitmap |
| 25 | 1 | level (tree node: 0 = leaf) |
| 26 | 2 | nitems (tree node) |
| 28 | 4 | reserved, 0 |

## Superblock (type 1)

The fields follow the header.

| Off | Size | Field |
|---|---|---|
| 32 | 8 | `DerpFS\0\0` |
| 40 | 4 | version = 1 |
| 44 | 4 | block size = 4096 |
| 48 | 8 | total blocks |
| 56 | 8 | first block of bitmap area 0 |
| 64 | 8 | first block of bitmap area 1 |
| 72 | 4 | B, blocks per bitmap area |
| 76 | 4 | slot (0 or 1); must equal own block − 1 |
| 80 | 8 | root node block |
| 88 | 8 | root node generation |
| 96 | 4 | tree height (1 = root is a leaf, at most 8) |
| 100 | 4 | bitmap summary: CRC32C over the B block CRCs of this slot's area (u32 LE, in order) |
| 104 | 8 | next object id |
| 112 | 8 | used blocks (set bits) |
| 120 | 16 | volume UUID |
| 136 | 32 | label, NUL-padded |

**Mount.** Read both slots. A slot is valid if its magic, CRC, block number,
version and geometry check out. Use the valid slot with the higher generation.
If neither block has the magic, the volume is "not recognized". If one has the
magic but neither is valid, the volume is damaged.

**Commit** of generation g+1 goes to slot s = (g+1) mod 2:

1. Write the file data, while the operation runs.
2. Write all dirty tree nodes.
3. Write the bitmap blocks of area s whose content changed.
4. Write superblock slot s.

Each slot owns its own bitmap area. Overwriting area s therefore never touches
the state described by the current superblock, g.

## Bitmap block (type 3)

Bytes 32–4095 hold 32512 bits. Bit *j* of byte *k* in area block *i* stands
for block i·32512 + k·8 + j. A set bit means the block is in use. Blocks 0
through 16+2B−1 are always set. Bits at or past `total` are 0.

**Allocator rule.** A block may be allocated only if it is free in the working
bitmap **and** in both on-disk areas. Blocks freed by a transaction become
free only when it commits. As a result, neither superblock's tree or data is
ever overwritten while that superblock is the newest or second-newest.

The older slot's area counts as stale when its summary CRC does not match.
That happens when a crash hit while the area was being rewritten. The older
slot is then ignored, both for protection and by the checker.

## The tree

There is one B+tree. Each key is 16 bytes: `u64 oid`, then `u64 x`, where
`x = type << 56 | offset` (56-bit offset). Keys are ordered by (oid, x),
unsigned. The height is at most 8.

**Leaf (level 0).** After the header come `nitems` records, packed and sorted
with no gaps:

| Size | Field |
|---|---|
| 16 | key |
| 2 | value length L (at most 1100) |
| L | value |

**Internal node.** After the header come `nitems` (1–127) entries of 32 bytes
each: `key[16]`, `u64 child block`, `u64 child generation`.

### Invariants

- Keys are strictly increasing within a node and across the tree.
- Every key in child *i* is ≥ key *i* and < key *i*+1. For the last entry, the
  upper bound is the bound the node itself inherited from its parent.
- A child has level = parent level − 1. Its header generation equals the
  generation stored in the parent, and is ≤ the superblock generation.
- No block is referenced twice. The set of blocks in use is exactly the fixed
  area plus every tree node plus every extent block, and it matches the bitmap.
- Only the root may be empty, and only as a leaf. Nodes are not rebalanced on
  delete: a leaf is merged with a neighbour when both fit into one leaf, empty
  nodes are freed, and a root with a single child is collapsed.

### Item types

| type | key | value |
|---|---|---|
| 1 INODE | (oid, 1, 0) | `u16 kind` (1 = file, 2 = dir), `u16 flags` = 0, `u32 nlink` = 1, `u64 size`, `u64 parent oid`, `u64 ctime_ns`, `u64 mtime_ns`, `u64 generation` (48 bytes) |
| 2 DIRENT | (dir oid, 2, h + p) | `u64 child oid`, `u8 kind`, `u8 name length n` (1–255), `name[n]` |
| 3 INLINE | (oid, 3, 0) | the file's bytes. Only when size ≤ 1024 (a file that size may also use an extent instead: sensitive files always do); the length equals the inode size |
| 4 EXTENT | (oid, 4, file byte offset, a multiple of 4096) | `u64 first block`, `u32 block count` (1–256), `u32 CRC32C of all count·4096 bytes on disk` |

- **Dirent hash.** h = FNV-1a-64(name) & 0x00FFFFFFFFFFFFF8, and the probe p is
  0–7. An insert takes the first free slot. A lookup checks all 8 slots and
  compares names.
- **Names** are UTF-8, 1–255 bytes, and contain no `/`, no NUL and no control
  characters. `.` and `..` are not allowed.
- **Root directory.** oid 256, with parent 256. New objects get oid
  `next_oid`, which is then incremented.
- **Extents** of a file cover [0, ⌈size/4096⌉·4096) without overlap. Each one
  ends at or before that bound, and padding bytes are zero. A file with size 0
  has no data items.
- **Timestamps** (`ctime_ns`, `mtime_ns`) are 0 until DerpOS has a clock. The
  inode's `generation` records the transaction that last changed it.

## Whole-volume check

Mounting checks only the superblocks, the root and (for a writable mount) the bitmap areas; every node and extent
is checked when it is read. `fsck <volume>` in the shell, and the kernel at every start for the system volume
DSystem ([install.md](install.md)), check everything at once (`kernel/src/derpfs/check.rs`, read only): every
tree node (checksum, own block, generation, level, record layout), the key order across all nodes and the bounds
the parents give, every extent (length, block count), no block referenced twice, and every referenced block set in
the bitmap of the newest superblock. Blocks set in the bitmap that nothing references are counted as leaked; they
waste space but cannot hurt. Data checksums are not read (that is done on every read). The walk is bounded (tree
height 8, at most 2^26 nodes). `derptool mkderpfs check` is the host-side checker.

## Secure delete

Copy-on-write means that a rewrite or a remove leaves the old bytes in the blocks it frees until a later write
reuses them. For sensitive files that is not acceptable (#70, `kernel/src/derpfs/scrub.rs`):

- **Sensitive** are `/derpos.users` and `/derpos.conf` in the root of every DerpFS volume, and the paths of the
  setting `Storage.SecureDelete` (up to 8 absolute paths; a folder covers everything below it). DerpOS stores no
  key material of its own on disk (LUKS keys live in memory only), so there is nothing else to list.
- A sensitive file is always stored in an extent, never INLINE: inline, its bytes would sit in a leaf that a write
  of any other file in the same leaf copies and frees, out of reach of the file's own transactions.
- A transaction that writes, renames or removes a sensitive file erases every block it freed (the old extents and the old
  tree nodes with the name and the extent pointers) with zeros. This happens **after** the commit, never before:
  until the new superblock is on the medium, the newest superblock still describes the old state, and erasing it
  first would turn a power cut into a damaged volume. The order is: commit g+1; commit g+2 without changes into
  the other slot, so neither superblock refers to the freed blocks any more; write the zeros; flush; return. The
  freed blocks cannot be allocated in between: they stay set in the older slot's bitmap area until g+2.
- `scrub <volume>` in the shell (the volume must not be mounted) erases all free space: one commit without changes
  first (so the blocks the last transaction freed count as free in both areas), then every block that is free in
  the working bitmap and both areas is overwritten in runs of up to 64 blocks, in steps of 32768 blocks with a
  flush and a progress line each. The duress wipe ([security.md](security.md)) does the same for DSystem.
- Flash media may keep old copies anyway (wear levelling); DerpOS does not send TRIM/discard.

## Limits of this implementation

- The Rust kernel flushes the disk cache before and after writing the superblock.
  The old C kernel (tag `c-reference`) did not flush; there the ordering guarantee depends on the drive.
- Files are written whole (no append or seek), up to MAX_FILE (32 MiB).
- There are no hard links, symlinks or permissions yet. The inode format
  leaves room for them.
- All three bitmaps (the working copy plus the two areas) are kept in memory,
  each about 32 KiB per GiB.
- The kernel's `mkfs` does not change the GPT type.
  `derptool mkderpfs format --set-type` does.
