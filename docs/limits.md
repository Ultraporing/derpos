# Limits

Sizes come from the machine: the installed RAM and the devices' BARs (#330). A bound exists only so that a hostile
program cannot take the memory the kernel needs. The shell command `limits` shows the values of the running machine,
`limits check` takes large amounts of memory the way programs and drivers do.

`RAM` is the usable memory the firmware reports.

| What | Bound | Before |
| --- | --- | --- |
| Kept for the kernel | RAM / 32, 32 MiB to 1 GiB | 32 MiB |
| Memory of one program | 3/4 of RAM (at least 512 MiB where there is that much); `limits program <MiB>\|all` grants more or less | 512 MiB |
| Address space of a 64 bit program | 256 GiB (program and interpreter in the first 4 GiB, `brk` to 64 GiB) | 1 GiB |
| ELF segment | the address space and the program's memory | 64 MiB |
| Windows image | 64 bit: 2 GiB, DLL files 1 GiB together; 32 bit: 640 MiB | 256 MiB, 80 MiB; 64 MiB |
| A frame of program memory | 4 KiB (no header) | 8 KiB were used |
| Threads of one program | RAM / 16 MiB, 256 to 8192 (512 KiB kernel stack each); all programs together as many, beyond that a new one is refused | 64 |
| Open files and sockets of one program (also `poll`, `epoll`) | RAM / 2 MiB, 1024 to 65533 | 64 (`poll`, `epoll`: 256) |
| `/tmp` of a `linux` run | RAM / 2 bytes, RAM / 16 KiB files (1024 to 1048576) | 32 MiB, 1024 |
| Pixels of one program's windows or bitmaps | RAM / 64, at least 24 Mi | 24 Mi |
| A file read whole | RAM / 4, at least 32 MiB, and as much as is free | 32 to 512 MiB |
| Native program file | a file read whole | 16 MiB |
| Device memory (BARs) | every memory BAR whole, up to 1 TiB, also above 4 GiB (display cards once their driver asks) | 16 MiB above 4 GiB |
| Driver pages (`alloc_pages`) | free RAM, blocks up to 4 MiB (Linux's order 10) | a 16 MiB arena, 256 KiB blocks |
| Driver DMA memory (`dma_alloc_coherent`) | one contiguous block of any size, below the device's address mask | as `kmalloc`, refused if it lay too high |
| Driver modules from a volume | 64 MiB each, 256 of them | 4 MiB, 64 |

What the kernel holds for a program (contents of its open files, what its epolls watch) counts against the program's
memory. Where memory runs out, the call fails (`ENOMEM`, `EAGAIN`, a full pipe); the kernel does not stop. Program
memory is taken from above 4 GiB first, so that what lies below stays for devices with 32 bit addresses.

## Not covered

- Memory is taken when it is asked for: there is no demand paging, so a program that reserves far more than it uses
  (Linux `MAP_NORESERVE`) gets an error.
- Contiguous memory can run short on a machine that ran for long (no compaction), and there is no bounce buffer for
  `dma_map_*` of memory above a device's mask.
- BARs are taken as the firmware sized them: a driver cannot resize one (`pci_resize_resource`), so a card with
  resizable BAR shows what the firmware chose.
- Still fixed: the address layout of 32 bit programs (`brk` 256 MiB, DLL area 224 MiB), DOS and 16 bit machines (their
  hardware's sizes), guest memory (3 GiB), and some bounds inside file system drivers (for example RAM / 16 KiB entries, 50000 to about a million, in a
  folder XFS writes, at most 16384 directory data blocks, and with 4 KiB directory blocks about 250000 entries, where
  the one node block of the hash tree ends; a change beyond that is refused before anything is written).
