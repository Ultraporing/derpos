# DOS programs (the DOS machine)

Issue #31: run DOS programs and games. This is the first step, a console DOS: `dos <file.com|file.exe> [arguments]`
runs a program in a real mode guest (`kernel/src/vm`), with its own 1 MiB of memory and the DOS and BIOS
services served by DerpOS. It needs a CPU with AMD-V and nested paging, or Intel VT-x with EPT and unrestricted guest
(`virt` tells); without it the command says so.

## How it works

- The guest starts in real mode; its interrupt table points into stubs at `F000:0000` (`0F 01 D9 CF`: `vmmcall; iret`, on Intel `vmcall`).
  A software interrupt leaves the guest with VMMCALL, the host serves it from the guest's registers and returns; the
  stub's `iret` restores the caller's flags (carry and zero are changed in the flags saved on the stack).
- On Intel VT-x a program that switches tasks in hardware (a task gate, or a far `JMP` or `CALL` to a TSS) is ended
  with a message; AMD-V carries the switch out.
- Served: INT 10h (teletype and text, mode query, VGA detection: 1A00h, 12h BL=10h; the graphics modes 4, 5, 6, 13h and the VESA ones, any other ends the program with a message), 11h, 12h, 13h
  (fails), 14h/17h (fail), 15h (a few), 16h (keyboard), 1Ah (ticks), 20h, 21h, 27h, 29h, 2Fh, 33h (no mouse driver).
  INT 21h: console input and output, `$` strings, buffered input, vectors (25h/35h), date and time, DTA, version,
  open/close/read/seek (files are read as a whole, read only), write to the console, IOCTL device info, memory
  blocks (48h/49h/4Ah), exit with code, PSP. Anything else fails with "invalid function" (carry set, AX=1).
- The BIOS tick counter at `0040:006C` follows the clock (18.2 Hz). The VGA status port 3DAh toggles its retrace bit.
- The keyboard (`keys.rs`): the BIOS buffer and the shift flags are where a PC keeps them (40:1Ah, 40:1Ch, the ring
  at 40:1Eh with 15 keys, 40:17h), so programs may read or empty it there; head and tail are checked at every use.
  Shift, Ctrl, Alt and the lock keys only set flags (INT 16h 02h/12h); Alt with a key gives the scan code without a
  character; INT 16h 05h puts a key in. INT 21h console input gives a key without a character (arrows, F keys) as 00
  and then its scan code, and 0Ch empties the buffer before it reads.
- INT 15h 86h waits the microseconds asked for (hardware interrupts are held back while it does), INT 1Ah 02h and 04h
  give the clock in BCD.
- CGA modes 4 and 5 (320x200, 4 colours) and 6 (640x200, 2 colours, shown with each line twice) at B800:0000
  (`cga.rs`): BIOS pixels (0Ch, with XOR, and 0Dh), background and palette through INT 10h 0Bh and port 3D9h. Text
  output of the BIOS and DOS is not drawn in graphics modes.
- VGA mode 13h (INT 10h mode set, pixel, palette functions; DAC ports 3C6-3C9; timed retrace bit on 3DA): the video
  memory at A000 is guest RAM, shown about 60 times a second: on the desktop in a window of its own (scaled when
  resized, keys go to the focused window, closing it stops the program), in the text console on the whole screen
  (restored on exit).
- DOS extenders: the guest may switch to protected mode itself (nothing of that is intercepted). CPUID answers as a
  586 with an FPU only, model specific registers read as zero. 32 MiB of extended memory sit above 1 MiB (INT 15h
  88h and E801h; the A20 line is always on), so DOS/4GW's raw mode works: the original DOS Doom 1.9 starts from
  its own DOOM.EXE and WAD. In protected mode timer and keyboard interrupts always go to the program's own table.
- Unchained VGA ("mode Y", planar): sequencer map mask, chain-4, CRTC start and offset are emulated; the window at
  A0000 is shown from the plane the program writes (one plane at a time at full speed). Several planes selected
  at once are copied by comparing what changed, so a write of a value the first plane already holds is missed.
  Latch copies (write mode 1) and read map select are not emulated.
- Text mode (80x25 at B800:0000): the BIOS and DOS output goes to the host's console as long as the program does not
  write the screen memory itself. The first direct write (Turbo C's conio does that) opens a screen of its own: a
  window on the desktop or the whole text console screen, drawn from the memory (code page 437, 16 colours,
  blinking, cursor), and INT 10h scrolling, character and attribute writes go into the memory. When the program
  ends the screen is written to the console as plain text.
- Drive A: `dos -a <volume> program` gives the program a second volume (a floppy image or any volume from `lsblk`,
  FAT12/16 or anything else DerpOS reads) as A: (and B:), read only: open, read, find files. INT 13h reads its
  sectors (CHS of the standard floppy sizes; reset, status, read, parameters, change line); writes fail as write
  protected. INT 25h and disk changes are still to come. While the program runs, no other console can mount the
  volume of A: or D: read-write, and a volume another console has mounted read-write is refused. If it is the volume
  the program writes to (C:), the drive is read anew after each write.
- Directories: mkdir, rmdir, chdir and the current directory (47h) work on the program's volume; relative names
  start in the current directory, ".." is resolved.
- Drive D: `dos -d <volume> program` gives the program a CD or its image (ISO 9660, Joliet) as D:, read only;
  MSCDEX is announced through INT 2Fh (1500h, 150Bh, 150Ch). Raw sector reads and CD audio are not served yet.
- PC speaker: PIT channel 2 and port 61h (bits 0 and 1) make a square wave in the host's audio stream (HDA), started
  when a program first switches the speaker on.
- AdLib (OPL2, ports 388h/389h): registers, the two timers (card detection) and a tone generator in integer arithmetic: nine channels
  of two operators, four waveforms, envelopes, feedback, FM and additive connection, vibrato, tremolo, key scale
  level and the rhythm section (register BDh: bass drum, snare, tom-tom, cymbal, hi-hat; the noisy instruments are
  approximated by an operator's envelope on noise). No key scale rate.
- Sound Blaster 16 (220h, IRQ 7, 8-bit DMA 1, 16-bit DMA 5, announced by BLASTER=A220 I7 D1 H5 T6; DSP 4.05): DSP
  reset, version, time constant or output rate (41h/42h), 8- and 16-bit, mono and stereo, signed and unsigned playback
  by single-cycle and auto-init DMA (the SB 2.0 commands 14h/1Ch/90h/91h and the SB16 commands Bxh/Cxh, pause,
  continue and exit auto-init for both widths), both 8237 controllers (channels 0-7), direct DAC, speaker on/off,
  the mixer (index 224h, data 225h: IRQ and DMA set-up in 80h/81h, the interrupt source in 82h, master and voice
  volumes 30h-33h, also set through the SB Pro registers 22h/04h), separate interrupt acknowledges (22Eh 8-bit, 22Fh 16-bit), interrupts at the end of blocks in real
  time (by the audio stream, or by the clock without a sound card). SB Pro stereo for the old commands (mixer 0Eh bit
  1). Creative ADPCM of 4, 2.6 and 2 bits (single-cycle with or without reference byte, auto-init). Recording (DSP
  24h, 2Ch, 98h, 99h and Bxh/Cxh with bit 3) writes by DMA; the microphone is opened only with `dos -m <program>`
  (needs the Audio right; the console says when it records), without it the program records silence. The mixer's
  master, voice and FM volumes (also the SB Pro's 22h, 04h, 26h) act on the output.
- MIDI (`midi.rs`, `midi_synth.rs`; BLASTER says P330): an MPU-401 at 330h/331h (reset, UART mode, acknowledges) and
  the DSP's MIDI output (38h and the UART modes 34h-37h). A synthesizer of its own plays the General MIDI stream:
  32 voices of triangle, square and saw waves by the instrument's family, noise and falling levels for the drums of
  channel 10, velocity, volume, expression, pan, sustain pedal and pitch bend; system exclusive messages are skipped.
  The mixer's FM volume (34h/35h, "MIDI" on the SB16) sets its level. It makes music recognisable, it does not sound
  like a sound module. No MIDI input, no sequencer of the MPU's intelligent mode.
- Interrupt controller: mask registers (21h, A1h), the in-service register (read after OCW3) for the timer, keyboard and
  Sound Blaster lines, end-of-interrupt, and the vector base set by ICW1-4 (extenders move it off 8-15).
- DPMI 0.9 host, stage 1 (`dos -p <program>`; off by default because DOS extenders such as DOS/4GW then take it instead of their own switching): INT 2Fh 1687h, the switch entry, host-owned GDT/IDT/LDT, INT 31h descriptors (0000-000C), real-mode vectors, protected-mode vectors, version, memory (0500-0502) from the XMS pool; INT 21h and the other BIOS/DOS services work from protected mode. DOS memory (0100/0101) works. The environment segment in the PSP (word 2Ch) is a selector while the program runs and is restored at its end; DJGPP programs start (tested with DOjS 1.14). Exceptions (faults, INT 31h 0203) are delivered to the program's handler with the DPMI 0.9 frame on the faulting stack; it resumes at the (checked) frame the handler returns, `dpmi_exc.rs`. Real-mode code's own software interrupts stay in real mode, except INT 1Ch, 23h and 24h, as DPMI says (below).
- DPMI, between the modes (`dpmi_frames.rs`, `dpmi_rm.rs`, `dpmi_irq.rs`): real-mode calls (0300 interrupt, 0301 far procedure, 0302 IRET procedure) with parameters from the program's stack and the caller's or a host stack. A vector the host serves itself runs at once; everything else runs in the guest after a switch to real mode, DOS EXEC included. Real-mode callbacks (0303/0304, 16 of them) call the program's handler with the registers in its call structure and the real-mode stack at DS:(E)SI. A hardware interrupt (timer, keyboard, Sound Blaster) goes to the program's protected-mode handler (0205, or INT 21h 25h) in either mode, otherwise to a hooked real-mode vector; INT 1Ch follows the same rule for timer ticks. What is interrupted is kept as a frame on the host's side, at most 8 deep, each with stacks of its own; a return that fits no frame ends the program. A software interrupt from protected mode that the host does not serve goes to a hooked real-mode vector and returns its registers and flags. 16-bit programs get 16-bit interrupt frames, 32-bit ones dwords. Raw mode switches (0306) jump between the modes with the new registers; the state save procedures (0305) have nothing to save (`dpmi_raw.rs`). 0900-0902 handle the interrupt flag. When real-mode code calls INT 1Ch, 23h or 24h and no real-mode handler keeps it, the program's protected-mode handler gets the general registers and gives its own back (no segment registers), and the caller's flags stay; a handler that passes the interrupt on, or calls the old real-mode handler through 0300-0302, is not entered a second time. The host itself raises neither 23h (Ctrl+C stops the program) nor 24h.
- VESA modes (INT 10h 4F00-4F03, 4F05-4F07, 4F09, 4F0A, VBE 2.0, `vbe.rs`, `vbe_display.rs`): 640x400, 640x480, 800x600 and 1024x768 with 256 colours, the last three also with 5:6:5 bits. The 2 MiB of video memory are guest RAM behind the extended memory: a linear frame buffer (a DPMI program maps it with INT 31h 0800, which accepts nothing else) and the 64 KiB window at A0000 with bank switching; host services (file reads, XMS and BIOS block moves, DMA) that touch the window use the bank it shows. On the text console only modes that fit the screen are offered. Scan line length (4F06) and display start (4F07) give panning and page flipping, 4F09 sets the palette, and 4F0A hands out 32-bit code for protected mode that only calls INT 10h.
- EXEC (4Bh, load and execute): the parent's registers, PSP, transfer area and memory blocks are kept, the child
  gets the largest free block (the parent must shrink its own with 4Ah first, as on DOS), 4Dh returns the exit code.
- EMS 4.0 (INT 67h, device name EMMXXXX0): 8 MiB in pages of 16 KiB, a window of four pages at E000:0000 (a mapping
  is a copy, written back when another page takes the place), handles, save and restore of the mapping.
- XMS 2.0 (INT 2Fh 4300h/4310h, far entry): allocate, free, lock, move and reallocate blocks of the extended memory, the
  HMA, A20 (always on); once a block is taken, INT 15h 88h reports no memory any more. INT 15h 87h (block move) too.
- More INT 21h: disk space (36h), country information (38h), file date (57h), create new (5Bh), extended open (6Ch),
  mkdir/rmdir/rename on a writable volume, InDOS flag, code page, handle count and commit.
- Files: open, create, read, write, seek, close, delete (41h), directory search (4Eh/4Fh, 8.3 names only). A file is held
  whole in memory while open; changes go to the volume when it is closed or the program ends, and fail on a volume that
  is mounted read only.
- The mouse (INT 33h): reset, position and ranges, buttons, movement counters (0Bh). Relative movement comes from the
  window as a game's raw mouse (the pointer stays inside after a click, Windows key or Alt+Tab free it) or, in the
  text console or in text mode in a terminal window, from the pointer devices (from the first INT 33h call on); a
  tablet's changes are turned into movement. The cursor is the program's to draw.
- Interrupts into the guest: the timer chip (ports 40h/43h, counted from the host's clock at the rate the program set)
  gives INT 8, the keyboard gives INT 9 with scan codes at port 60h (press and release, cursor and function keys),
  PIC end-of-interrupt (20h, specific or for the
  highest line in service; a timer tick in service holds the next one back) and mask (21h) are taken. The BIOS stubs
  of INT 8 and INT 9 end their interrupt themselves. An interrupt is delivered only if the program hooked the
  vector (an unhooked INT 8 would do nothing the host does not do already), and only when the guest's interrupt flag
  is set. `HLT` waits for the next interrupt the program asked for. The host looks at the guest only 100 times a
  second, so ticks that are due are delivered in bursts: right before an IRET of the handler (an SVM intercept, on VT-x an
  exit for the open interrupt window; only while ticks wait) the next one goes in, up to 8 behind, so 140 Hz and more arrive in full. Other ports read 0xFF, writes are dropped.
- Programs: `.COM` (one segment, at most 65280 bytes) and `.EXE` (MZ, relocations). PSP at `0800:0000`, memory to 640 KiB.
- Ctrl+C stops the program.

## Network (packet driver)

`dos -n <program>` gives the program a network card as DOS knows it: a packet driver after FTP Software's PC/TCP
Packet Driver Specification, which programs with their own TCP/IP stack use ([mTCP](http://www.brutman.com/mTCP/),
WATTCP and the like). It needs the Network right and a card of the host with an address (`dhcp`). One guest or DOS
program uses the network at a time.

- The driver sits on INT 60h (`PKT DRVR` at the handler's fourth byte); received frames come with IRQ 3. Functions:
  `driver_info`, `access_type`, `release_type`, `send_pkt`, `get_address`, `reset_interface`, `set_rcv_mode`,
  `get_rcv_mode`, `get_statistics`. DPMI programs call it through INT 31h 0300 and receive through a real mode
  callback (0303).
- The network is the one of `guest -n` (docs/guest.md): the program has the address 192.168.77.2 (DHCP offers it), the
  router 192.168.77.1 answers ARP, DHCP and ping and translates TCP, UDP and echo requests to the host's address. The
  name server is the host's. Nothing from outside reaches the program but answers to what it sent. This machine, its
  link, multicast and broadcast are barred; the local network is reachable.
- `dos -n --listen <program>` also lets TCP connections from other machines in, for servers and FTP's active mode. As
  for `run --listen`, only a request sent by one other machine to this machine's address opens one, and only on ports
  from 1024 up (mTCP's FTPSrv and HTTPServ need such a port: `-port 2121`); ports the host itself listens on or uses
  stay its own, as do the translator's (40000-40255). At most 64 such connections are kept. The program's address is
  then the host's, so the address it names in FTP's `PORT` can be reached: run DHCP again with `--listen` (a
  configuration written without it keeps 192.168.77.2, which only passive mode and listening can use).
- `-e NAME=value` (before the program, as often as needed) sets an environment variable, and what a batch file `SET`s
  is the environment of the programs it starts. mTCP finds its configuration this way:

```
mount d0p1 -w
dos -n -e MTCPCFG=C:\MTCP.CFG DHCP.EXE          (MTCP.CFG holds the line: PACKETINT 0x60)
dos -n -e MTCPCFG=C:\MTCP.CFG HTGET.EXE http://example.com/
```

The frames and every pointer the program hands to the driver are checked; handles (8), waiting frames (32) and the
frames of one interrupt (16) are bounded.

## Batch files

`run file` and Run in the explorer do the same for a `.COM` or an MZ `.EXE` without PE header (`classify` in `batchrun.rs`): it runs in the DOS machine (foreground only, `&` is refused), while a 16-bit Windows program (NE header) runs natively, not in the DOS machine (docs/windows-programs.md).

Old DOS games often start through a `.BAT`, and Windows has `.CMD`; both run with `dos file.bat [args]`, `run file.bat` or Run in the explorer. `kernel/src/batch.rs` is the interpreter (it knows no machine), `kernel/src/shellcmd/batchrun.rs` the host: a `.COM` or DOS `.EXE` runs in the DOS machine with the options given to `dos` (`-a`, `-d`, `-p`), a Windows (PE) or DerpOS (ELF) program like `run` does, `CALL x.bat` runs a nested batch file, one started without `CALL` does not return. The exit code of a program is the `ERRORLEVEL`; `CD` changes the shell's folder. Served: `@`, `REM`, `::`, `:label`, `ECHO`, `SET`, `%0`-`%9`, `%*`, `%VAR%`, `%%`, `SHIFT`, `GOTO` (`:EOF`), `CALL :label`, `IF [NOT] ERRORLEVEL n | EXIST f | a==b`, `FOR %%v IN (...) DO`, `PAUSE`, `CLS`, `EXIT [/B] [n]`, `LH`; `PATH`, `PROMPT`, `MODE`, `VER` and the like do nothing, `>nul` is dropped. Reported and skipped: other redirection and pipes. Missing: `&`, `&&`, `||`, parentheses blocks, `SET /A`, `SETLOCAL`, `%~` modifiers. The file is untrusted: at most 256 KiB, 4000 lines, 20000 steps, 64 variables, 8 `CALL :label` levels, 6 nested files. Reference for the semantics: Wikibooks "Windows Batch Scripting" (cmd.exe; DOS's COMMAND.COM is simpler).

## Not there yet (in this order)

1. The 16 colour EGA and VGA modes (0Dh, 0Eh, 10h, 12h) and the 40 column text modes 0 and 1; BIOS and DOS text in
   graphics modes.
2. A speed limit ("turbo button").
3. More of DPMI (see above).

## Security

The guest is hostile input (see `docs/security.md`). It sees only its own memory; every address it passes to a service
is checked against its RAM (`Dos::guest`), counts are bounded (strings 32 KiB, file names 127 bytes, files 16 MiB), and
whatever the host does not know ends the guest. Every I/O port, MSR, CPUID and virtualisation instruction leaves the
guest. The files a program may read are those of the volume mounted by the shell, named by the program; it can write
nothing but the console.

## Reference and test material

Sources for DOS programming: Ralf Brown's Interrupt List, the OSDev wiki (VGA, PIT), Ray Duncan's *Advanced MS-DOS
Programming* (pcjs.org copy) and the awesome-dos list (github.com/DOSAlliance/DOCS-awesome-dos, CC0).

Test programs with a clear licence: Second Reality (public domain, with source), the FreeDOS games packages (licence per
package) and itch.io DOS jam entries whose page names a licence. Shareware games (Keen 1, Wolfenstein 3D, Doom) are
used locally only and are never added to the repository.
