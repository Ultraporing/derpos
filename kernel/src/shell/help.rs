//! The text of `help`; tab completion also takes its words from it.

pub(super) const HELP: &str = "help      this text (keys: Up/Down history, Tab completes commands, files, volumes, settings; Tab twice lists)
gui       graphical desktop (Ctrl+Alt+Q returns)
clear     clear the screen
echo ..   print text
mem       memory usage
power     frequency, idle states, temperature, power draw; power performance|balanced|powersave, power boost on|off
cpuinfo   the processor, its instruction set extensions and what is saved and used
memtest   test the kernel heap
cpus      running CPU cores
memmap    the firmware's memory map
limits    memory, program and device bounds (limits check; limits program <MiB>|all|default)
threadtest  run threads on all cores
schedbench  context switches and wake-ups per second
top       live CPU load, memory, threads and programs (q ends, s sorts; top -n 1: one frame)
date      local date and time; date -u, date +FORMAT, date -s \"YYYY-MM-DD HH:MM[:SS]\"
uptime    time since boot
cal       a month as a calendar in the language of the settings: cal [month [year]]
backdoor  BACKDOOR: Boot Address, Core Kernel Data: Origin, Operating-system, Release (prints the version; a joke name)
callccp   CCP: Core Count and Parallelism (prints the core count; a joke name)
callyahu  YAHU: Yield And Halt Until (yields, sleeps to the next interrupt; a joke name)
tz        time zone: tz list [filter], tz set <zone>, tz rtc utc|local; also timedatectl
locale    language, region, formats: locale list|set <region>|format <category> <region>|hours 24|12
kbd       keyboard layouts: kbd list|set <name>|next|enable|disable|shortcut
settings  all settings; settings set <key> <value>, save [file], load [file]
ntp       ntp sync [server]: set the clock over the network (SNTP); ntp on|off
ds <file.ds> [args]  run a DerpScript (also ./name.ds); test, [[ ]], trap, shift, true, false, sleep, exit, blocks, here-documents: docs/derpscript.md
int3      test the breakpoint handler
crash     trigger an invalid opcode (halts)
reboot    restart the machine
shutdown  power off
secureboot  UEFI Secure Boot state
acpi      ACPI tables, processors, IOAPIC
irq       device interrupts per vector and source (not claimed: the device had nothing)
security  which CPU protections are on
bench     bench [-n N] <command>: time a command; bench list | bench algos [filter]: micro benchmarks
peek      peek <file> <offset> [length]: hex dump of a range
poke      poke <file> <offset> <text>: write text inside a file
truncate  truncate <file> <length>: cut or extend a file
poweroff-acpi  power off through ACPI, bypassing UEFI
lspci     PCI devices
display   screen driver and size; display modes, display mode <W>x<H> (virtio-gpu, standard VGA: at once)
          display linux (virtio-gpu under Linux's DRM driver), display selftest
lsusb     USB devices
input     the input layer: focus, queues, dropped events, hooks
chvt <1-6>  switch to another text console (also Alt+F1..F6; Shift+PgUp scrolls back); tty lists them, who shows logins
mux [attach|ls]  terminal multiplexer: panes and windows; Ctrl+B then % or \" split, arrows, x, z, c, n, p, d detach (docs/mux.md)
lsblk     disks and partitions
lsos      installed operating systems (Windows, Linux) and the volume each is on
mount <v> [<path>] [-w]  mount a volume, also at a path (read-only unless -w; v: id, alias or name from lsblk), umount [<v> or <path>]
alias [<v> <name> | -d <name>]  names of your choice for volumes, kept by `settings save` (docs/volumes.md)
eject <d>  unmount and eject the medium of a CD/DVD or floppy drive (d1 from lsblk)
unlock <v> [-w]  open a LUKS1, LUKS2 or BitLocker volume (password or 48-digit recovery password; -w: mount it read-write), lock [<v>] forgets the keys
unlock <v> --key <file.BEK> [-w]  open a BitLocker volume with its startup key file (on a mounted volume)
mkfs <v> [--force]  format a partition as DerpFS (native, crash-safe); fsck <v> checks a whole DerpFS volume
install --migrate [<v>] [--yes]  move an install that is all on the boot partition to DSystem
scrub <v>  erase the free space of a DerpFS volume (old copies of rewritten or removed files)
net       network card and address
ping <name|a.b.c.d>  send echo requests
http <host[:port]> [path]  fetch a web page
https <[name@]host[:port]> [path]  the same over TLS 1.3, the certificate is checked
fetch <url> [file]  download over http or https into a file (follows redirects)
set [NAME=value], unset NAME  shell variables, used as $NAME or ${NAME}
source <file> [args]  run the lines of a file as commands (# comments)
cmd | cmd, cmd > file, cmd >> file  pipes and redirection; after a pipe: grep [-i -v -c] pat [file], sort [-r], uniq, rev, wc, head/tail [-n], cat, tee file
twoconn <host[:port]> [path]  open two connections at once (test)
firmware [list | get <name> [folder] | licence <name> | remove <name>]  device firmware, downloaded on request
trust [file]  add a root certificate (DER or PEM); without a file: count the roots
sound     the sound card and its codec; beep [hz] [ms], streamtone [hz[,hz]] [ms], play <file.wav>
volume [0-100|mute|unmute|system|dos|programs 0-100]  the mixer's volumes; record <file.wav> [seconds]  from the microphone
dns <name>  look up an address
dhcp      ask for an address again
guest [-m MiB] [-p N] [-t seconds] [-c \"args\"] [-d disk] [-o system | <bzImage> [initrd] | -f <OVMF>]  boot a Linux, or UEFI firmware, in a virtual machine (Ctrl+] stops it)
run <file> [args]  start a program (--listen first: a Linux program may serve the network; Ctrl+C stops it, Ctrl+Alt+Del stops it for sure, Ctrl+D ends input); with & at the end it runs in the background
native <program> [args]  a DerpOS program (SDK: docs/sdk.md); testreport [-o <file>] <program|folder>...  run native tests and write report.txt for an issue
linux <program> [args]  a program of an installed Linux (found by itself; -l [part] lists, -s <v> picks, --listen: server)
ps, kill <number>, wait [%number]  programs in the background (their files are served at the prompt); wait until they end
edit <file>  text editor (Ctrl+S save, Ctrl+O save as, Ctrl+W search, Ctrl+G help, Ctrl+X exit); less <file>, more <file>  page through a text (also after a pipe)
ls cd pwd cat sum mkdir touch wc head tail [-n] <file>
write [-a] [-x] [-o <offset> [-i]] <file> <data>  no newline is added; -a appends, -x data is hex digits, -o overwrites from a byte offset, -o -i inserts there; text escapes \\n \\r \\t \\\\ \\xHH
cut <file> <offset> <length>  remove a range and close the gap (insert and cut are not atomic)
cp [-r] <from> <to>, mv <from> <to>, rm [-r] <path>  (to a folder: into it)
crc32 sha256 sha512 <file>
find [folder] <part of a name>, du [folder], stat <path>, hexdump <file> [bytes], cmp <a> <b>, reg <hive> [key]
selftest  check checksum, compression and TLS crypto code
user add|list|del <name>, passwd, login <name>, logout, whoami  the DerpOS login (off until the first account; docs/security.md)
duress [set|off]  opt-in duress PIN and password: typed at any credential prompt they wipe the accounts, settings and keys";
