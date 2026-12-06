"""Regression test: boots a build in QEMU and checks shell output.

    python -I tools/regress.py [build dir] [work dir] [linuxwin.img]

"-" stands for the default of a position. The build dir defaults to build-rs of this checkout, the work dir to .regress/<branch> (cleared at the start, so
every branch or git worktree has its own and several runs can go on side by side). The optional image is a disk made
by real Linux tools (NTFS p1, ext4 p2). QEMU_DIR can be overridden. Ports are chosen free, nothing is shared.
Everything runs headless.
"""
import functools, hashlib, http.server, os, re, struct, shutil, socket, subprocess, sys, threading, time

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# nothing is written outside the project: temporary files of this run and its children go to .scratch/tmp
_tmp = os.path.join(root, ".scratch", "tmp")
os.makedirs(_tmp, exist_ok=True)
os.environ["TEMP"] = os.environ["TMP"] = os.environ["TMPDIR"] = _tmp


def free_port():
    """A TCP port p where p and p + 1 are free (the driver uses a pair: serial and monitor)."""
    for _ in range(200):
        a = socket.socket()
        a.bind(("127.0.0.1", 0))
        p = a.getsockname()[1]
        b = socket.socket()
        try:
            b.bind(("127.0.0.1", p + 1))
            return p
        except OSError:
            continue
        finally:
            a.close()
            b.close()
    raise SystemExit("no free port")


def branch_name():
    try:
        out = subprocess.run(["git", "-C", root, "branch", "--show-current"], capture_output=True, text=True).stdout.strip()
    except OSError:
        out = ""
    return "".join(c if c.isalnum() or c in "-_" else "-" for c in out) or "detached"


build = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 and sys.argv[1] != "-" else os.path.join(root, "build-rs")
if len(sys.argv) > 2 and sys.argv[2] != "-":
    work = os.path.abspath(sys.argv[2])
else:
    work = os.path.join(root, ".regress", branch_name())
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
image = os.path.abspath(sys.argv[3]) if len(sys.argv) > 3 else None
qemu = os.environ.get("QEMU_DIR", r"F:\qemu")
port = int(os.environ.get("PORT", "0")) or free_port()
mkdisk = os.path.join(root, "tools", "mkdisk.py")
failures = []


def check(name, ok):
    print(("PASS " if ok else "FAIL ") + name)
    if not ok:
        failures.append(name)


def boot(extra, steps):
    """steps: list of (command or number of seconds to wait); returns outputs per command.

    A command given as bytes is sent as it is, otherwise as UTF-8."""
    shutil.copy(os.path.join(qemu, "share", "edk2-i386-vars.fd"), os.path.join(work, "vars.fd"))
    shutil.rmtree(os.path.join(work, "esp"), ignore_errors=True)
    shutil.copytree(os.path.join(build, "esp"), os.path.join(work, "esp"))
    p = subprocess.Popen(
        [os.path.join(qemu, "qemu-system-x86_64.exe"), "-machine", "q35", "-m", "512", "-smp", "4", "-net", "none",
         "-display", "none", "-serial", f"tcp:127.0.0.1:{port},server=on,wait=off",
         "-drive", "if=pflash,format=raw,readonly=on,file=" + os.path.join(qemu, "share", "edk2-x86_64-code.fd"),
         "-drive", "if=pflash,format=raw,file=vars.fd",
         "-drive", "format=raw,file=fat:esp,if=none,id=boot,readonly=on",
         "-device", "virtio-blk-pci,drive=boot,bootindex=1"] + extra, cwd=work)
    outputs, log = [], b""
    try:
        for _ in range(40):
            time.sleep(0.25)
            try:
                s = socket.create_connection(("127.0.0.1", port))
                break
            except OSError:
                pass
        s.settimeout(0.2)

        def until(mark, seconds):
            nonlocal log
            start, end = len(log), time.time() + seconds
            while time.time() < end:
                try:
                    log += s.recv(65536)
                except OSError:
                    pass
                if mark in log[start:]:
                    break
            return log[start:].decode("utf-8", "replace").replace("\r", "")

        until(b"derp> ", 90)
        for step in steps:
            if isinstance(step, (int, float)):
                time.sleep(step)
                continue
            s.sendall((step if isinstance(step, bytes) else step.encode()) + b"\r")
            outputs.append(until(b"derp> ", 60))
    finally:
        p.kill()
        p.wait()
    outputs += [""] * 64
    return outputs


def new_disk(name):
    path = os.path.join(work, name)
    if os.path.exists(path):
        os.remove(path)
    subprocess.run([sys.executable, "-I", mkdisk, path], check=True, capture_output=True)
    return path


def disk_ok(path):
    return subprocess.run([sys.executable, "-I", mkdisk, "--check", path], capture_output=True).returncode == 0


os.makedirs(work, exist_ok=True)

o = boot([], ["help", "mem", "memtest", "int3", "uptime", 5, "uptime"])
check("help", "shutdown" in o[0])
check("memtest", "memtest: OK" in o[2])
check("int3", "returned from breakpoint" in o[3])
try:
    a, b = (int(x.split("(")[1].split()[0]) for x in (o[4], o[5]))
    check(f"timer rate ({b - a} ticks in ~5 s)", 350 <= b - a <= 800)
except (IndexError, ValueError):
    check("timer rate", False)

attach = {
    "ahci": lambda d: ["-drive", f"format=raw,file={d},if=none,id=d1", "-device", "ide-hd,drive=d1,bus=ide.1"],
    "nvme": lambda d: ["-drive", f"format=raw,file={d},if=none,id=d1", "-device", "nvme,drive=d1,serial=derp1"],
    "usb": lambda d: ["-device", "qemu-xhci,id=x", "-drive", f"format=raw,file={d},if=none,id=d1",
                      "-device", "usb-storage,bus=x.0,drive=d1"],
}
for kind, args in attach.items():
    disk = new_disk(kind + ".img")
    o = boot(args(os.path.basename(disk)),
             ["mount d0p1 -w", "write new.txt written by DerpOS", "mkdir docs", "cp hello.txt docs/copy.txt",
              "write hello.txt overwritten", "write tmp.txt x", "rm tmp.txt", "mount d0p1",
              "cat new.txt", "cat docs/copy.txt", "cat hello.txt", "ls", "irq"])
    check(f"{kind}: FAT32 write and re-read",
          "written by DerpOS" in o[8] and "Hello from FAT32!" in o[9] and "overwritten" in o[10]
          and "tmp.txt" not in o[11].lower())
    check(f"{kind}: FAT32 structure", disk_ok(disk))
    if kind in ("nvme", "ahci"):
        # completions arrive as MSI-X (NVMe) or MSI (AHCI) interrupts, none is lost to a timeout
        import re as _re
        # q35 has an AHCI controller of its own that takes a vector too: the busiest vector counts
        counts = [int(n) for n in _re.findall(r"vector 0x[0-9a-f]+: (\d+) interrupts", o[12])]
        count = max(counts, default=0)
        check(f"{kind}: completion interrupts arrive", count > 10)

# the programs and the demo stick the file and sound tests use
demo = os.path.join(root, "user", "target", "x86_64-unknown-none", "release", "demo")
musl = os.path.join(root, "user-std", "target", "x86_64-unknown-linux-musl", "release", "hello-std")
# the same program linked at a fixed address (ELF type EXEC), built into its own target directory
nopie_dir = os.path.join(work, "nopie")
env = dict(os.environ, CARGO_TARGET_DIR=nopie_dir,
           RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=static -C linker=rust-lld -C link-self-contained=yes -C link-arg=-no-pie")
subprocess.run(["cargo", "build", "--release"], cwd=os.path.join(root, "user-std"), env=env, check=True, capture_output=True)
nopie = os.path.join(nopie_dir, "x86_64-unknown-linux-musl", "release", "hello-std")
subprocess.run(["cargo", "build", "--release"], cwd=os.path.join(root, "user-win"), check=True, capture_output=True)
winexe = os.path.join(root, "user-win", "target", "x86_64-pc-windows-msvc", "release", "hello-win.exe")
subprocess.run(["cargo", "build", "--release"], cwd=os.path.join(root, "user-winstd"), check=True, capture_output=True)
winstd = os.path.join(root, "user-winstd", "target", "release", "hello-winstd.exe")
subprocess.run(["cargo", "build", "--release"], cwd=os.path.join(root, "user-windll"), check=True, capture_output=True)
testdll = os.path.join(root, "user-windll", "target", "x86_64-pc-windows-msvc", "release", "testdll.dll")
udisk = os.path.join(work, "user.img")
# a WAV file for the sound test: 0.4 s of 800 Hz at 22050 Hz, mono, 16 bit
import math, wave
tone = os.path.join(work, "tone.wav")
with wave.open(tone, "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(22050)
    w.writeframes(b"".join(struct.pack("<h", int(12000 * math.sin(2 * math.pi * 800 * i / 22050))) for i in range(int(22050 * 0.4))))
if os.path.exists(udisk):
    os.remove(udisk)
nl = chr(10)
open(os.path.join(work, "s.sh"), "w", newline=nl).write("# a test script" + nl + "set WHO=world" + nl + "" + nl + "echo hello $WHO" + nl + "echo ${WHO}wide | rev" + nl)
open(os.path.join(work, "r.sh"), "w", newline=nl).write("source R.SH" + nl)
subprocess.run([sys.executable, "-I", mkdisk, udisk, "DEMO.ELF=" + demo, "MUSL.ELF=" + musl, "NOPIE.ELF=" + nopie, "TONE.WAV=" + tone, "WIN.EXE=" + winexe, "WINSTD.EXE=" + winstd, "TESTDLL.DLL=" + testdll, "OTHER.DLL=" + testdll, "NTUSER.HIV=" + os.path.join(root, "tools", "fixtures", "derptest.hiv"), "S.SH=" + os.path.join(work, "s.sh"), "R.SH=" + os.path.join(work, "r.sh")], check=True, capture_output=True)
new_disk("early.img")  # these tests change the stick; the demo stick stays as it is
# file commands on a FAT32 volume: recursive copy, move into a folder, recursive remove
o = boot(["-drive", "format=raw,file=early.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
         ["mount d0p1 -w", "mkdir a", "write a/x.txt one", "mkdir a/b", "write a/b/y.txt two", "cp -r a c", "cat c/b/y.txt",
          "mv hello.txt c", "ls c", "touch t.txt", "wc a/x.txt", "head -1 a/b/y.txt", "rm -r a", "rm -r c", "ls", "rm -r /"])
check("cp -r copies a folder tree", "two" in o[6])
check("mv moves a file into a folder", "hello.txt" in o[8] and "hello.txt" not in o[14].lower())
check("touch, wc and head", "t.txt" in o[14] and "1 lines, 1 words, 4 bytes" in o[10] and "two" in o[11])
check("rm -r removes folders", "<DIR>" not in o[14])
check("rm -r / is refused", "refusing" in o[15])

# positional access: read a range, write inside a file, grow it with a gap, cut it
o = boot(["-drive", "format=raw,file=early.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"], ["mount d0p1 -w", "write range.txt 0123456789", "peek range.txt 2 5", "poke range.txt 3 ABC", "cat range.txt",
              "poke range.txt 14 Z", "stat range.txt", "truncate range.txt 4", "cat range.txt", "stat range.txt"])
check("positional I/O (peek, poke, truncate)", "23456" in o[2] and "012ABC6789" in o[4] and "file, 15 bytes" in o[6] and "012A" in o[8] and "file, 4 bytes" in o[9])

# long names on FAT32: created, listed, read back after a remount, removed
o = boot(["-drive", "format=raw,file=early.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
         ["mount d0p1 -w", "write MixedCase.txt one", "mkdir Dokumente_und_Bilder", "write Dokumente_und_Bilder/Datei_äöü_€.txt two",
          "write a_really_long_file_name_number_two.document three", "write a_really_long_file_name_number_three.document four",
          "umount", "mount d0p1", "ls", "cat Dokumente_und_Bilder/Datei_äöü_€.txt", "mount d0p1 -w",
          "rm a_really_long_file_name_number_two.document", "write bad:name.txt x", "ls", 'write "My Notes.txt" hello there', 'cat "My Notes.txt"'])
check("long names survive a remount", all(n in o[8] for n in ["MixedCase.txt", "Dokumente_und_Bilder", "a_really_long_file_name_number_two.document", "a_really_long_file_name_number_three.document"]))
check("long name with Unicode in a folder", "two" in o[9])
check("quoted name with a space", "\nhello there\n" in o[15])
# the entry of a file made by DerpOS carries the time of the clock (QEMU's clock is the host's, UTC)
import calendar, struct
fat_image = open(os.path.join(work, "early.img"), "rb").read()
at = fat_image.find(b"MYNOTE~1TXT", 1 << 20)
if at < 0:
    check("FAT timestamp from the clock", False)
else:
    _, cdate, _, _, mtime, mdate = struct.unpack_from("<HHHHHH", fat_image, at + 14)
    made = calendar.timegm((1980 + (mdate >> 9), mdate >> 5 & 15, mdate & 31, mtime >> 11, mtime >> 5 & 63, (mtime & 31) * 2))
    check(f"FAT timestamp from the clock ({abs(time.time() - made):.0f} s off)", abs(time.time() - made) < 600)
check("long name removed, bad name refused", "number_two" not in o[13] and "number_three" in o[13] and "not allowed" in o[12])

# sound: the HDA card records into a WAV file; the pitch and length are measured
def measure(path):
    """(frequency, seconds, peak) of what was recorded, or None."""
    d = open(path, "rb").read()
    rate = struct.unpack_from("<I", d, 24)[0]
    n = (len(d) - 44) // 4
    left = struct.unpack("<%dh" % (n * 2), d[44:44 + n * 4])[::2]
    loud = [i for i, v in enumerate(left) if abs(v) > 200]
    if len(loud) < 100:
        return None
    seg = left[loud[0]:loud[-1] + 1]
    crossings = sum(1 for x, y in zip(seg, seg[1:]) if (x < 0) != (y < 0))
    return crossings / 2 / (len(seg) / rate), len(seg) / rate, max(map(abs, left))


def sound_boot(steps):
    wav = os.path.join(work, "out.wav")
    if os.path.exists(wav):
        os.remove(wav)
    o = boot(["-audiodev", "wav,id=snd0,path=" + wav, "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0",
              "-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"], steps)
    return o, (measure(wav) if os.path.exists(wav) else None)


o, m = sound_boot(["sound", "beep 1000 300", "beep 5 5"])
check("sound card found", "HDA codec" in o[0] and "output" in o[0])
check("beep: 1000 Hz for 0.3 s" + (f" ({m[0]:.0f} Hz, {m[1]:.2f} s)" if m else ""),
      bool(m) and abs(m[0] - 1000) < 60 and abs(m[1] - 0.3) < 0.08 and m[2] > 6000)
check("bad beep arguments are reported", "usage: beep" in o[2])
o, m = sound_boot(["mount d0p1", "play tone.wav", "play missing.wav"])
check("play: WAV file (22.05 kHz mono) at 800 Hz for 0.4 s" + (f" ({m[0]:.0f} Hz, {m[1]:.2f} s)" if m else ""),
      bool(m) and abs(m[0] - 800) < 60 and abs(m[1] - 0.4) < 0.1)
check("missing sound file is reported", "play: " in o[2])

# command history with the arrow keys (ESC [ A is Up, ESC [ B is Down)
o = boot([], ["echo first", "echo second", b"\x1b[A", b"\x1b[A\x1b[A", b"\x1b[A\x1b[A\x1b[B\x1b[B"])
check("Up recalls the last command", o[2].count("second") == 2)
check("Up twice recalls an older one", o[3].count("first") == 2)
check("Down returns to an empty line", "\nfirst\n" not in o[4] and "\nsecond\n" not in o[4])

# a disk with 4096-byte sectors (NVMe): partitions, reading and writing through the 512-byte view
d512 = new_disk("d512.img")
d4k = os.path.join(work, "d4k.img")
subprocess.run([sys.executable, "-I", os.path.join(root, "tools", "mk4k.py"), d512, d4k], check=True)
o = boot(["-drive", "format=raw,file=d4k.img,if=none,id=d1",
          "-device", "nvme,drive=d1,serial=derp4k,logical_block_size=4096,physical_block_size=4096"],
         ["lsblk", "mount d0p1 -w", "write new.txt written on 4K", "cp hello.txt copy.txt", "mount d0p1", "cat new.txt", "cat copy.txt"])
check("4K sectors: partitions found", "d0p1" in o[0] and "d0p2" in o[0])
check("4K sectors: FAT32 write and re-read", "written on 4K" in o[5] and "Hello from FAT32!" in o[6])

o = boot([], ["date"])
import datetime, re
m = re.search(r"(d{4}-d{2}-d{2} d{2}:d{2}:d{2}) UTC".replace("d", chr(92) + "d"), o[0])
check("date shows the clock", bool(m) and abs((datetime.datetime.strptime(m.group(1), "%Y-%m-%d %H:%M:%S").replace(tzinfo=datetime.timezone.utc) - datetime.datetime.now(datetime.timezone.utc)).total_seconds()) < 600)

o = boot([], ["cpus", "threadtest"])
check("four CPUs started", "CPU 3: APIC id 3" in o[0])
check("threads on all CPUs", "threadtest: OK" in o[1] and "4 CPU(s) used" in o[1])

# UTF-8 on the serial line: echo of the typed line and the output of echo
text = "€ éà ΔЖ 中文 é \U0001f600"
o = boot([], [f"echo {text}",
              b"echo a\xffb\xe2\x82",  # invalid byte, truncated sequence before Enter
              b"echo \xc0\xaf/\xed\xa0\x80/\xf4\x90\x80\x80",  # overlong, surrogate, too large
              "echo x中\x7f\x7fy", "echo xé\x7fy", "echo " + "中" * 90 + ".", "echo ok"])
check("UTF-8 echo", o[0].count(text) == 2)
check("invalid UTF-8 shows U+FFFD", "\na�b�\n" in o[1])
check("overlong, surrogate and too large are rejected",
      "\n" + "�" * 2 + "/" + "�" * 3 + "/" + "�" * 4 + "\n" in o[2])
# DEL removes the wide character (two columns), the next one the space or x before it
check("backspace over a wide character", "x中" + "\b \b" * 3 + "y\ny\n" in o[3])
check("backspace over a combining mark", "xé\b \by\nxy\n" in o[4])
check("long line of wide characters", "\n" + "中" * 90 + ".\n" in o[5])
check("console alive after Unicode", "\nok\n" in o[6])

# a web server on the loopback; QEMU's user network reaches it as 10.0.2.2
www = os.path.join(work, "www")
os.makedirs(www, exist_ok=True)
open(os.path.join(www, "index.html"), "w").write("DerpOS TCP test OK" + chr(10))
open(os.path.join(www, "big.txt"), "w").write(("x" * 79 + chr(10)) * 750)  # 60000 bytes
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(http.server.SimpleHTTPRequestHandler, directory=www))
server.RequestHandlerClass.log_message = lambda *a: None
threading.Thread(target=server.serve_forever, daemon=True).start()
web_port = server.server_address[1]
o = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1",
          "-netdev", "user,id=n0", "-device", "e1000,netdev=n0"],
         ["mount d0p1", "run demo.elf", "run demo.elf fault", "run demo.elf priv", "run demo.elf badptr",
          "run demo.elf memory", "run demo.elf count", "echo alive",
          "mount d0p1 -w", "run demo.elf copy hello.txt copy.txt", "cat copy.txt", "run demo.elf cat copy.txt",
          "run demo.elf cat missing.txt",
          "run demo.elf copy demo.elf two.elf", "run two.elf memory", "mount d0p1", "run demo.elf copy hello.txt no.txt",
          "mount d0p1 -w", "run demo.elf seek seek.txt", "net", "ping 10.0.2.2",
          f"http 10.0.2.2:{web_port} /index.html", f"http 10.0.2.2:{web_port} /big.txt", "run demo.elf libc", "run musl.elf a b", "run musl.elf ls /", "run musl.elf size hello.txt", "run musl.elf size nothing", "run musl.elf threads", "run musl.elf fork", "run musl.elf pipe", "run musl.elf bench", "run musl.elf signal",
          "mount d0p1 -w", "run demo.elf bigseek big.bin", "stat big.bin"])
ov = boot(["-cpu", "max", "-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
         ["mount d0p1", "run musl.elf avx"])
check("AVX registers survive task switches", "avx: sums [2400000.0, 4800000.0, 7200000.0, 9600000.0]" in ov[1])
ov = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"], ["mount d0p1", "run musl.elf avx"])
check("without AVX the program notices", "avx: not available" in ov[1])
on = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
          ["mount d0p1", "run nopie.elf a b", "run nopie.elf fork", "run nopie.elf threads", "run nopie.elf signal", "run nopie.elf ls /", "memmap", "memtest"])
check("program linked at a fixed address runs", 'sum 55, args ["nopie.elf", "a", "b"]' in on[1] and "NOPIE.ELF" in on[5] and "memtest: OK" in on[7])
check("fixed address program: fork, threads, signals", "child sees 99" in on[2] and "joined 8002000" in on[3] and "child ended by signal 15" in on[4])
qo = boot([], ["set X=5", "echo '$X' \"a  b\" 'c d'", "echo 'x|y' | wc", "echo $X"])
check("shell: single quotes keep $X and | as text", "$X a  b c d" in qo[1] and "1 lines, 1 words, 4 bytes" in qo[2] and "5" in qo[3].split("\n")[1:2])
check("memmap shows the reserved range", "is kept free" in on[6])
check("program seeks", "seek OK" in o[18])
check("big file (3 MiB) written in pieces, patched, read back by range", any("bigseek OK" in x for x in o) and any("big.bin: file, 3145731 bytes" in x for x in o))
check("network card found", "e1000" in o[19] and "link up" in o[19])
check("address by DHCP", "(DHCP)" in o[19] and "10.0.2.15" in o[19])
check("ping gets answers", "4 of 4 answered" in o[20])
check("web page over TCP", "200 OK" in o[21] and "DerpOS TCP test OK" in o[21])
import re
size = re.search(r"\[(\d+) bytes in all", o[22])
check("C library style system calls", "libc OK" in o[23])
check("std program lists a directory", "file 18 HELLO.TXT" in o[25] and "entries" in o[25])
check("std program asks for file sizes", "hello.txt is 18 bytes" in o[26] and "No such file" in o[27])
check("std threads: spawn, join, mutex and channel", "threads: total 8002000 joined 8002000 seen [0, 1, 2, 3]" in o[28])
check("fork, wait and execve", "child sees 99" in o[29] and "parent value 1, waited true, status 7" in o[29] and "hello.txt is 18 bytes" in o[29] and "exec child finished true, status 0" in o[29])
check("pipe, dup2, fork and exec", "pipe: got \"hello.txt is 18 bytes\", status 0" in o[30] and "write without reader -1" in o[30])
check("signals: handler, default action, handler in a child", "signal: handler ran 2 times" in o[32] and "child ended by signal 15" in o[32] and "handler in the child, status 5" in o[32])
print(chr(10).join(l for l in o[31].splitlines() if l.startswith("bench:")))
check("syscall benchmark runs", "bench: open+read" in o[31])
check("Rust std program with musl", "sum 55" in o[24] and '["musl.elf", "a", "b"]' in o[24])
check("large answer over TCP", bool(size) and int(size.group(1)) >= 60000)
check("program copies a file", "copied" in o[9] and "Hello from FAT32" in o[10])
check("program reads a file", "Hello from FAT32" in o[11])
check("program sees a missing file", "cat failed" in o[12])
check("program copies in several pieces", "copied" in o[13] and "memory OK" in o[14])
check("program cannot write a read-only volume", "copy failed" in o[16])
check("user program", "Hello from user mode" in o[1])
check("user cannot read kernel memory", "exception 14" in o[2] and "NOT STOPPED" not in o[2])
check("user cannot use cli", "exception 13" in o[3] and "NOT STOPPED" not in o[3])
check("system calls refuse bad input", "bad pointer refused" in o[4] and "unknown call refused" in o[4])
check("user memory", "memory OK" in o[5])
check("sleep and exit code", "5 done" in o[6] and "exit code 7" in o[6])
check("system survives", "alive" in o[7])

ot2 = boot(["-netdev", "user,id=n0", "-device", "e1000,netdev=n0"], ["dhcp", f"twoconn 10.0.2.2:{web_port} /big.txt"])
check("two TCP connections at once", "two connections:" in ot2[1] and len(set(ot2[1].split("two connections:")[1].split(" bytes")[0].strip().split(" and "))) == 1 and "twoconn:" not in ot2[1])
os.makedirs(os.path.join(www, "sub"), exist_ok=True)
open(os.path.join(www, "sub", "index.html"), "w").write("redirect target OK" + chr(10))
of = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1", "-netdev", "user,id=n0", "-device", "e1000,netdev=n0"],
          ["mount d0p1 -w", "dhcp", f"fetch http://10.0.2.2:{web_port}/big.txt got.bin", "ls", f"fetch http://10.0.2.2:{web_port}/sub redir.txt", "cat redir.txt", f"fetch http://10.0.2.2:{web_port}/nothing.txt", "fetch ftp://x/y"])
op = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
          ["mount d0p1 -w", "echo hello > r.txt", "cat r.txt", "echo more >> r.txt", "cat r.txt | wc", "ls | grep -i demo", "ls | sort -r | head -2",
           'echo "a|b > c"', "echo x | nosuch", "echo one two | tee t.txt", "cat t.txt", "echo apple banana | rev", "grep hello r.txt", "echo a > ", "source S.SH", "echo $WHO", "set", "unset WHO", "echo [$WHO]", "source R.SH", "source nothing.sh", "find tone", "find / -", "du", "stat hello.txt", "hexdump hello.txt 16", "cmp hello.txt hello.txt", "cmp hello.txt demo.elf"])
check("redirect: > and >> write files", "hello" in op[2] and "hello" in op[2])
check("pipe: cat | wc", "2 lines, 2 words" in op[4])
check("pipe: ls | grep", "DEMO.ELF" in op[5] and "MUSL.ELF" not in op[5])
check("pipe: ls | sort -r | head -2", op[6].count(chr(10)) == 3)
check("quotes protect | and >", "a|b > c" in op[7])
check("pipe into a non-filter is refused", "cannot read from a pipe" in op[8])
check("source: runs a script with variables", "hello world" in op[14] and "ediwdlrow" in op[14] and "a test script" not in op[14])
check("variables: $NAME, set and unset", "world" in op[15] and "WHO=world" in op[16] and "[]" in op[18])
check("source: nesting is limited, missing file reported", "nested too deeply" in op[19] and "source:" in op[20])
check("find and du", "/TONE.WAV" in op[21] and "1 found" in op[21] and "bytes in" in op[23] and "files" in op[23])
check("stat, hexdump and cmp", "file, 18 bytes" in op[24] and "00000000  " in op[25] and "identical, 18 bytes" in op[26] and "differ at byte" in op[27])
ob = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
          ["mount d0p1", "ps", "run musl.elf sleep 60 &", 1, "ps", "kill 1", 1, "ps", "run musl.elf ls / &", 2, "ps", "kill 99", "echo alive"])
bgall = "".join(ob)
check("background: nothing running at first", "no programs in the background" in ob[1])
check("background: started, listed, killed", "[1] started musl.elf" in bgall and "running   musl.elf" in bgall and "asked to end" in bgall and "[1] musl.elf finished, exit code 130" in bgall and "done (130)" in bgall)
check("background: its files are served at the prompt", "[2] started musl.elf" in bgall and "file 18 HELLO.TXT" in bgall and "[2] musl.elf finished" in bgall)
check("kill: unknown number refused, shell alive", "no such program" in bgall and "alive" in ob[-1 - ob[::-1].index(next(x for x in reversed(ob) if x))])
bwork = os.path.join(work, "bgdesk")
shutil.rmtree(bwork, ignore_errors=True)
os.makedirs(bwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", bwork, "--disk", udisk, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf ls / &", "wait:3", "type:ps", "wait:1", "expect:HELLO.TXT", "expect:[1] musl.elf finished", "expect:done (0)"],
                   capture_output=True, text=True, timeout=240)
check("background program from the desktop terminal", r.returncode == 0)
shutil.rmtree(bwork, ignore_errors=True)
os.makedirs(bwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", bwork, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "type:gui", "wait:2", "type:echo first", "wait:1", "move:40,785", "click", "wait:1", "move:40,705", "click", "wait:1",
                    "type:echo second", "wait:1", "move:140,785", "click", "wait:1", "type:echo again", "wait:1", "expect:first", "expect:second", "expect:again"],
                   capture_output=True, text=True, timeout=240)
check("desktop: a second terminal window", r.returncode == 0)
om = boot(["-smp", "16", "-m", "16384"], ["mem", "cpus", "memtest", "threadtest"])
check("16 CPUs and 16 GiB are used", "free of 16" in om[0] and "CPU 15: APIC id 15" in om[1] and "memtest: OK" in om[2] and "16 CPU(s) used" in om[3])
lwork = os.path.join(work, "gui-launch")
shutil.rmtree(lwork, ignore_errors=True)
os.makedirs(lwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", lwork, "--disk", udisk, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1", "type:gui", "wait:2", "move:850,390", "click", "wait:1", "click", "wait:3", "expect:Hello from Rust std on Windows"],
                   capture_output=True, text=True, timeout=240)
check("desktop: opening a program in the file browser runs it", r.returncode == 0)
gwork = os.path.join(work, "gui-win")
shutil.rmtree(gwork, ignore_errors=True)
os.makedirs(gwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", gwork, "--disk", udisk, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1", "type:gui", "wait:2", "type:run winstd.exe gui", "wait:3", "move:200,194", "click", "wait:1", "move:150,246", "click", "wait:1", "type:hi", "wait:1", "move:160,270", "click", "wait:1", "move:400,130", "click", "wait:1", "type:q", "wait:2",
                    "expect:buttons 1 edit \"hi\" checked 1"],
                   capture_output=True, text=True, timeout=240)
check("desktop: a Windows program opens a window, gets clicks and keys", r.returncode == 0)
owin = boot(["-drive", "format=raw,file=user.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"],
            ["mount d0p1 -w", "run win.exe one \"two three\"", "cat WINOUT.TXT", "rm WINOUT.TXT", "run winstd.exe a b", "run winstd.exe size HELLO.TXT", "run winstd.exe copy HELLO.TXT W.TXT", "cat W.TXT", "rm W.TXT", "run winstd.exe threads 12", "run winstd.exe dll", "run winstd.exe dllimport", "run winstd.exe dllrt", "reg NTUSER.HIV", "run winstd.exe reg " + chr(34) + "Sub One" + chr(34) + " " + chr(34) + chr(34)])
check("Windows program with Rust std and the MSVC runtime", 'sum 55, args ["A", "B"]' in owin[4] and "HELLO.TXT is 18 bytes" in owin[5] and "copied 18 bytes" in owin[6] and "Hello from FAT32!" in owin[7] and "threads 12: shared 71994000, joined 71994000, received 71994000" in owin[9] and "dll: add 42, counter 101 102, greeting \"hello from a DLL\", missing null true" in owin[10] and "dllimport: add 42" in owin[11] and "dllrt: counter 101 102" in owin[12] and "Answer = REG_DWORD    42 (0x2a)" in owin[13] and "reg: status 0 kind 0 Greeting=" + chr(34) + "Hello Registry" + chr(34) + " missing 2 blob 0 kind 3 [1, 2, 3, 4, 5]" in owin[14] and "reg: subkeys [" + chr(34) + "Sub One" + chr(34) + ", " + chr(34) + "Sub Two" + chr(34) + "]" in owin[14])
check("Windows program: PE loaded, kernel32 calls, files", "Hello from a Windows program" in owin[1] and 'command line: win.exe one "two three"' in owin[1] and "HELLO.TXT has 18 bytes: Hello from FAT32!" in owin[1] and "exit code 7" in owin[1] and "written by a Windows program" in owin[2])
# signatures of filesystems DerpOS cannot mount are named: BitLocker in partition 1, APFS in partition 2
det = os.path.join(work, "detect.img")
shutil.copy(udisk, det)
with open(det, "r+b") as img:
    img.seek(2 * 512)
    entries = img.read(512)
    starts = [struct.unpack_from("<Q", entries, 128 * i + 32)[0] for i in range(2)]
    img.seek(starts[0] * 512 + 3)
    img.write(b"-FVE-FS-")
    img.seek(starts[1] * 512 + 32)
    img.write(b"NXSB")
od = boot(["-drive", "format=raw,file=detect.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1"], ["lsblk", "mount d0p1", "mount d0p2"])
check("lsblk names BitLocker and APFS", "BitLocker" in od[0] and "APFS" in od[0])
check("mount explains an unsupported volume", "APFS" in od[2] and "not supported yet" in od[2])
shutil.rmtree(bwork, ignore_errors=True)
os.makedirs(bwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", bwork, "--disk", udisk, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf sleep 2 &", "wait:1", "move:40,785", "click", "wait:1", "move:40,705", "click", "wait:1",
                    "type:echo second", "wait:4", "expect:second", "expect:[1] musl.elf finished"],
                   capture_output=True, text=True, timeout=240)
check("desktop: background output with a second terminal open", r.returncode == 0)
shutil.rmtree(bwork, ignore_errors=True)
os.makedirs(bwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", bwork, "--disk", udisk, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf sleep 25", "wait:1", "move:40,785", "click", "wait:1", "move:40,705", "click", "wait:1",
                    "type:echo second", "wait:2", "expect:second", "wait:25", "expect:awake", "type:echo done", "wait:1", "expect:done"],
                   capture_output=True, text=True, timeout=240)
check("desktop: a program in one terminal does not block another", r.returncode == 0 and r.stdout.index("second") < r.stdout.index("awake"))
shutil.rmtree(bwork, ignore_errors=True)
os.makedirs(bwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", bwork, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "type:gui", "wait:2", "type:help", "wait:1", "move:683,443", "down", "move:900,650", "move:1000,720", "up", "wait:1",
                    "type:echo after resizing", "wait:1", "expect:after resizing"],
                   capture_output=True, text=True, timeout=240)
check("desktop: terminal window can be resized", r.returncode == 0)
# drag and drop in the desktop's file browser: drop note.txt on the folder box
shutil.rmtree(bwork, ignore_errors=True)
os.makedirs(bwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", bwork, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1 -w", "cmd:write note.txt hello", "cmd:mkdir box", "type:gui", "wait:2",
                    "move:850,228", "down", "move:850,200", "move:850,174", "up", "wait:1", "key:esc", "wait:1",
                    "cmd:cat /box/note.txt", "expect:hello", "cmd:ls /", "expect:box"],
                   capture_output=True, text=True, timeout=240)
check("desktop file browser: drag and drop moves a file", r.returncode == 0 and "note.txt" not in r.stdout.split("derp> ls /")[-1])
check("tee, rev and grep with a file", "one two" in op[10] and "ananab elppa" in op[11] and "hello" in op[12] and "file name is missing" in op[13])
check("fetch: downloads a file", "60750 bytes saved to got.bin" in of[2] and "got.bin" in of[3])
check("fetch: follows a redirect", "redirect target OK" in of[5])
check("fetch: errors are reported", "answered 404" in of[6] and "must start with http" in of[7])
ov2 = boot(["-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0"], ["net", "ping 10.0.2.2", f"http 10.0.2.2:{web_port} /big.txt"])
check("virtio-net: found, address by DHCP", "virtio-net" in ov2[0] and "link up" in ov2[0] and "10.0.2.15" in ov2[0])
check("virtio-net: ping and a 60 KB page over TCP", "4 of 4 answered" in ov2[1] and "bytes in all" in ov2[2])

# the desktop's text editor: open a file with the mouse, type, save with Ctrl+S
dwork = os.path.join(work, "editor")
shutil.rmtree(dwork, ignore_errors=True)
os.makedirs(dwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", dwork, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1 -w", "cmd:write note.txt hello", "type:gui", "wait:2", "move:850,210", "click", "wait:1", "click", "wait:1",
                    "key:end", "key:shift-1", "key:home", "key:a", "key:b", "key:ctrl-s", "wait:1", "key:esc", "wait:1", "cmd:cat note.txt", "expect:abhello!"],
                   capture_output=True, text=True, timeout=240)
check("desktop editor edits and saves a file", r.returncode == 0)
# renaming in the desktop's file browser: select a file, press Rename, append a letter, Enter
shutil.rmtree(dwork, ignore_errors=True)
os.makedirs(dwork)
r = subprocess.run([sys.executable, "-I", os.path.join(root, ".claude", "skills", "run-derpos", "driver.py"), "--work", dwork, "--efi",
                    os.path.join(build, "esp", "EFI", "BOOT", "BOOTX64.EFI"), "--port", str(free_port()),
                    "cmd:mount d0p1 -w", "cmd:write note.txt hello", "type:gui", "wait:2", "move:850,210", "click", "wait:1",
                    "move:1032,153", "click", "wait:1", "key:x", "key:ret", "wait:1", "key:esc", "wait:1", "cmd:cat note.txtx", "expect:hello", "cmd:ls", "expect:note.txtx"],
                   capture_output=True, text=True, timeout=240)
check("desktop file browser renames a file", r.returncode == 0)

o = boot([], ["selftest"])
check("checksum, compression and TLS crypto selftest", "selftest: 56 of 56 passed" in o[0])

# https: a local OpenSSL TLS 1.3 server with its own CA, which the kernel is told to trust
import shutil as _sh
if _sh.which("openssl"):
    tls = os.path.join(work, "tls")
    shutil.rmtree(tls, ignore_errors=True)
    os.makedirs(tls)
    def ossl(*a, **k):
        subprocess.run(["openssl", *a], check=True, capture_output=True, cwd=tls, env=dict(os.environ, MSYS_NO_PATHCONV="1"), **k)
    open(os.path.join(tls, "ca.ext"), "w", newline=chr(10)).write("basicConstraints=critical,CA:true" + chr(10) + "keyUsage=critical,keyCertSign" + chr(10))
    open(os.path.join(tls, "leaf.ext"), "w", newline=chr(10)).write("subjectAltName=DNS:test.derpos" + chr(10) + "basicConstraints=critical,CA:false" + chr(10))
    ossl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "ca.key")
    ossl("req", "-new", "-x509", "-key", "ca.key", "-subj", "/CN=DerpOS test CA", "-days", "2", "-extensions", "v3_ca", "-addext", "basicConstraints=critical,CA:true", "-addext", "keyUsage=critical,keyCertSign", "-outform", "DER", "-out", "ca.der")
    ossl("x509", "-inform", "DER", "-in", "ca.der", "-out", "ca.pem")
    ossl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "leaf.key")
    ossl("req", "-new", "-key", "leaf.key", "-subj", "/CN=test.derpos", "-out", "leaf.csr")
    ossl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-sha256", "-extfile", "leaf.ext", "-out", "leaf.pem")
    open(os.path.join(tls, "index.html"), "w").write("hello over TLS" + chr(10))
    tport = 18000 + os.getpid() % 1000
    srv = subprocess.Popen(["openssl", "s_server", "-accept", str(tport), "-cert", "leaf.pem", "-key", "leaf.key", "-tls1_3",
                            "-ciphersuites", "TLS_CHACHA20_POLY1305_SHA256", "-WWW", "-quiet"], cwd=tls, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    tdisk = os.path.join(work, "tls.img")
    if os.path.exists(tdisk):
        os.remove(tdisk)
    subprocess.run([sys.executable, "-I", mkdisk, tdisk, "CA.DER=" + os.path.join(tls, "ca.der")], check=True, capture_output=True)
    time.sleep(1)
    try:
        ot = boot(["-cpu", "max", "-drive", "format=raw,file=tls.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1",
                   "-netdev", "user,id=n0", "-device", "e1000,netdev=n0"],
                  ["mount d0p1", "dhcp", f"https test.derpos@10.0.2.2:{tport} /index.html", "trust CA.DER",
                   f"https test.derpos@10.0.2.2:{tport} /index.html", f"https other.derpos@10.0.2.2:{tport} /index.html"])
    finally:
        srv.kill()
    check("https: unknown CA is refused", "not signed by a trusted authority" in ot[2])
    check("https: TLS 1.3 page with a trusted CA", "hello over TLS" in ot[4])
    check("https: wrong host name is refused", "not for this host" in ot[5] and "hello over TLS" not in ot[5])
else:
    print("SKIP https (no openssl)")

disk = new_disk("derpfs.img")
o = boot(attach["ahci"](os.path.basename(disk)),
         ["mkfs d0p2 --force", "mount d0p2 -w", "mkdir d", "write d/a.txt kept", "cp d/a.txt b.txt",
          "rm d/a.txt", "mount d0p2", "cat b.txt", "ls d",
          "mount d0p2 -w", 'mkdir "Ordner €"', 'write "Ordner €/中文 é.txt" Inhalt ßЖ', "mount d0p2",
          'ls "Ordner €"', 'cat "Ordner €/中文 é.txt"', "ls"])
check("DerpFS: write and re-read", "kept" in o[7] and "a.txt" not in o[8])
check("DerpFS: non-ASCII names round-trip",
      "  中文 é.txt\n" in o[13] and "Inhalt ßЖ\n" in o[14] and "Ordner €" in o[15])
check("DerpFS: structure", subprocess.run(
    [sys.executable, "-I", os.path.join(root, "tools", "mkderpfs.py"), "check", disk, "2"],
    capture_output=True).returncode == 0)

if image:
    args = ["-drive", f"format=raw,file={image},if=none,id=d1,snapshot=on", "-device", "ide-hd,drive=d1,bus=ide.1"]
    for part, fs, hello_sum, long_sum, umlaut_sum in (("d0p2", "ext4", 1432, 2869, 3559),
                                                      ("d0p1", "NTFS", 1486, 2923, 3613)):
        o = boot(args, [f"mount {part}", "sum hello.txt", "sum big.bin", 'sum "A long name with spaces.txt"',
                        "sum Grüße.txt", "sum dir/sub/deep.txt", "sum many/f299.txt", "ls many"])
        check(f"{fs}: mount", f"({fs}) read-only" in o[0])
        check(f"{fs}: sums",
              f"sum {hello_sum}" in o[1] and "5243657 bytes, sum 668735857" in o[2]
              and f"sum {long_sum}" in o[3] and f"sum {umlaut_sum}" in o[4] and "sum 622" in o[6])
        check(f"{fs}: 300 files listed", o[7].count(".txt") == 300)
        o = boot(args, [f"mount {part}", "ls"])
        check(f"{fs}: non-ASCII name listed", "Grüße.txt" in o[1])
        if fs == "ext4":
            name = "Ünï €中文 😀.txt"
            o = boot(args, [f"mount {part} -w", f'write "{name}" Inhalt', f"mount {part}", "ls", f'cat "{name}"'])
            check("ext4: non-ASCII name round-trip", f"  {name}\n" in o[3] and "Inhalt\n" in o[4])
            # native positional I/O: across a block boundary, a gap (hole), cut and grow, in place inside a big file
            o = boot(args, [f"mount {part} -w", "write rt.bin 0123456789", "poke rt.bin 4090 ABCDEFGHIJKL", "peek rt.bin 4088 14",
                            "poke rt.bin 20000 XY", "stat rt.bin", "peek rt.bin 19998 4", "truncate rt.bin 4093",
                            "peek rt.bin 4088 16", "truncate rt.bin 9000", "sum rt.bin", "poke big.bin 8190 ABCDEFGH",
                            "peek big.bin 8188 12", "stat big.bin", f"mount {part}", "sum rt.bin", "peek big.bin 8188 12"])
            check("ext4: poke across a block boundary", "41 42 43 44 45 46 47 48 49 4a 4b 4c" in o[3])
            check("ext4: poke past the end leaves a gap of zeros", "file, 20002 bytes" in o[5] and "00 00 58 59" in o[6])
            check("ext4: truncate cuts, truncate grows with zeros", "41 42 43" in o[8] and "44 45" not in o[8]
                  and "9000 bytes, sum 733" in o[10])
            check("ext4: poke inside a big file keeps its size", "41 42 43 44 45 46 47 48" in o[12] and "file, 5243657 bytes" in o[13])
            # seven separate extents (the tree gets a leaf block), cut back below that, remount
            o = boot(args, [f"mount {part} -w", "write ms.bin a", "poke ms.bin 4096 B", "poke ms.bin 12288 C", "poke ms.bin 20480 D",
                            "poke ms.bin 28672 E", "poke ms.bin 36864 F", "poke ms.bin 45056 G", "sum ms.bin",
                            "truncate ms.bin 20000", "sum ms.bin", "truncate ms.bin 100", "sum ms.bin", f"mount {part}", "sum ms.bin"])
            check("ext4: file with several extents", "45057 bytes, sum 518" in o[8])
            check("ext4: truncating a file with several extents", "20000 bytes, sum 240" in o[10] and "100 bytes, sum 107" in o[12])
            check("ext4: several-extent changes survive a remount", "100 bytes, sum 107" in o[14])
            check("ext4: positional changes survive a remount", "9000 bytes, sum 733" in o[15] and "41 42 43 44 45 46 47 48" in o[16])
            if "positional changes survive a remount" in failures[-1:]:
                print("   got:", repr(o[14:]))

if image:
    # positional I/O on NTFS (a copy of the Linux made image, checked from outside after the writes): resident files
    # that stay in the record or move out, fragmented files, gaps, shrinking and growing again, remount
    import hashlib, re as _re, runpy
    with open(image, "rb") as f:
        f.seek(1024)
        ntfs_start = struct.unpack("<Q", f.read(128)[32:40])[0]
    checker = os.path.join(root, "tools", "ntfs_check.py")
    saved = sys.argv
    sys.argv = ["ntfs_check", image, str(ntfs_start), ""]
    lib = runpy.run_path(checker, run_name="ntfs_check_lib")
    sys.argv = saved
    ref = lib["Volume"](image, ntfs_start)
    ref_names = {n: r for n, r, _ in lib["check_dir"](ref, 5, [])}

    def ref_data(name):
        return ref.attr_data(ref.mft_record(ref_names[name]), 0x80, "")[0]

    nimg = os.path.join(work, "ntfsrange.img")
    shutil.copyfile(image, nimg)
    model = {"hello.txt": bytearray(ref_data("hello.txt")), "big.bin": bytearray(ref_data("big.bin"))}
    ops, marks = ["mount d0p1 -w"], [None]

    def op(cmd, mark):
        ops.append(cmd)
        marks.append(mark)

    def mk(name, text):
        model[name] = bytearray(text.encode() + b"\n")
        op(f"write {name} {text}", None)

    def poke(name, off, text):
        m = model[name]
        if len(m) < off:
            m.extend(bytes(off - len(m)))
        m[off:off + len(text)] = text.encode()
        op(f"poke {name} {off} {text}", f"wrote {len(text.encode())} bytes at {off}")

    def trunc(name, n):
        m = model[name]
        m[n:] = bytes(max(0, n - len(m))) if n > len(m) else b""
        op(f"truncate {name} {n}", "is now")

    # resident: in the record, with a gap, shorter, longer
    mk("r1.txt", "hello")
    poke("r1.txt", 2, "XY")
    poke("r1.txt", 10, "Q")
    trunc("r1.txt", 3)
    trunc("r1.txt", 20)
    # resident that outgrows its record: a gap, then bytes across a cluster boundary, then the head
    mk("r2.txt", "hello")
    poke("r2.txt", 5000, "TAIL")
    poke("r2.txt", 4090, "ACROSS-BOUNDARY")
    poke("r2.txt", 0, "H")
    # an existing resident file from Linux tools becomes a file of clusters through a plain extension
    poke("hello.txt", 0, "J")
    poke("hello.txt", 9000, "END")
    # a file of clusters: grows, is cut short, is extended again (what was cut off must read as zeros), emptied
    mk("c.bin", "start")
    poke("c.bin", 20000, "AAAAAAAAAAAAAAAAAAAAAAAA")
    trunc("c.bin", 100)
    trunc("c.bin", 30000)
    poke("c.bin", 8190, "CROSS")
    trunc("c.bin", 0)
    poke("c.bin", 0, "Z")
    mk("d.bin", "start")
    poke("d.bin", 20000, "AAAAAAAAAAAAAAAAAAAAAAAA")
    trunc("d.bin", 100)
    trunc("d.bin", 30000)
    poke("d.bin", 8190, "CROSS")
    poke("d.bin", 29990, "TAIL-TAIL-TAIL-TAIL")
    # two files that grow in turns: many fragments
    for name in ("a.bin", "b.bin"):
        mk(name, "x")
        poke(name, 5000, name)
    for i in range(1, 8):
        for name in ("a.bin", "b.bin"):
            poke(name, 4096 * (1 + i) + 100, f"{name}-{i}-")
    poke("a.bin", 8092, "inside-over-bound-" * 8)
    # a long gap
    mk("g.bin", "g")
    poke("g.bin", 1000000, "END-OF-GAP")
    poke("g.bin", 500000, "middle")
    # a file made by Linux tools: in place, across its clusters, past its end, cut short
    poke("big.bin", 4090, "in-place-across-cluster")
    poke("big.bin", 1048570, "MiB")
    poke("big.bin", len(model["big.bin"]) + 5000, "past-the-end")
    names = list(model)
    op("umount", None)
    o = boot(["-drive", f"format=raw,file={os.path.basename(nimg)},if=none,id=d1", "-device", "ide-hd,drive=d1,bus=ide.1"], ops)
    check("NTFS positional writes ran", all(m is None or m in o[i] for i, m in enumerate(marks)))
    sizes = " ".join(f"file:{n}={len(model[n])}:{hashlib.sha256(bytes(model[n])).hexdigest()}" for n in names)
    chk = subprocess.run([sys.executable, "-I", checker, nimg, str(ntfs_start), ""] + sizes.split(), capture_output=True, text=True)
    print(chk.stdout[-600:], chk.stderr[-300:])
    check("NTFS positional writes: structure, sizes and content checked from outside", chk.returncode == 0 and chk.stdout.count("NTFS FILE OK") == len(names))

    def hexbytes(text):
        out = bytearray()
        for line in text.split("\n"):
            if _re.match(r"[0-9a-f]{8}  ", line):
                out += bytes.fromhex(line[10:58].replace(" ", ""))
        return bytes(out)

    # the kernel reads it back by ranges after a remount
    reads = []
    for n in names:
        size = len(model[n])
        offsets = {0, max(0, size - 70), 4090, 4096 * 3 - 5, size - 1, size}
        if size <= 70000:
            offsets |= set(range(0, size, 4096))
        for off in sorted(offsets):
            reads.append((n, off, 64))
        reads.append((n, size + 10, 8))  # beyond the end
    o = boot(["-drive", f"format=raw,file={os.path.basename(nimg)},if=none,id=d1,snapshot=on", "-device", "ide-hd,drive=d1,bus=ide.1"],
             ["mount d0p1"] + [f"peek {n} {off} {ln}" for n, off, ln in reads] + [f"stat {n}" for n in names])
    good = True
    for i, (n, off, ln) in enumerate(reads):
        want = bytes(model[n][off:off + ln])
        if hexbytes(o[1 + i]) != want:
            good = False
            print("peek mismatch", n, off, hexbytes(o[1 + i])[:40], want[:40])
    check("NTFS read_at: ranges over clusters, fragments, gaps and the end", good)
    check("NTFS stat sizes", all(f"file, {len(model[n])} bytes" in o[1 + len(reads) + i] for i, n in enumerate(names)))

# native range I/O on FAT32 and exFAT: peek, poke and truncate against a model, across cluster borders, with gaps,
# after a remount; then a structure check of the image
def make_exfat_disk(path, sectors=65536, spc=8):
    """A small exFAT volume as partition 1 of an MBR disk (identity up-case table, 4 KiB clusters)."""
    fat_off, fat_len, heap_off = 128, 64, 256
    clusters = (sectors - heap_off) // spc
    boot_sector = bytearray(512)
    boot_sector[0:3] = b"\xeb\x76\x90"
    boot_sector[3:11] = b"EXFAT   "
    struct.pack_into("<QQIIIII", boot_sector, 64, 2048, sectors, fat_off, fat_len, heap_off, clusters, 4)
    struct.pack_into("<IHHBBBB", boot_sector, 100, 0x12345678, 0x0100, 0, 9, spc.bit_length() - 1, 1, 0x80)
    boot_sector[510:512] = b"\x55\xaa"
    region = boot_sector + bytearray(512 * 10)
    for i in range(1, 9):
        region[i * 512 + 508:i * 512 + 512] = b"\x00\x00\x55\xaa"
    total = 0
    for i, b in enumerate(region):
        if i not in (106, 107, 112):
            total = ((total >> 1 | (total & 1) << 31) + b) & 0xFFFFFFFF
    region += struct.pack("<I", total) * 128
    vol = bytearray(sectors * 512)
    vol[0:len(region)] = region
    vol[12 * 512:12 * 512 + len(region)] = region
    fat = struct.pack("<IIIII", 0xFFFFFFF8, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF)
    vol[fat_off * 512:fat_off * 512 + len(fat)] = fat
    heap, cb = heap_off * 512, spc * 512
    vol[heap] = 0x07  # clusters 2 (bitmap), 3 (up-case table), 4 (root) are in use
    upcase = b"\xff\xff\xff\xff"
    vol[heap + cb:heap + cb + 4] = upcase
    usum = 0
    for b in upcase:
        usum = ((usum >> 1 | (usum & 1) << 31) + b) & 0xFFFFFFFF
    struct.pack_into("<BB18xIQ", vol, heap + 2 * cb, 0x81, 0, 2, (clusters + 7) // 8)
    struct.pack_into("<B3xI12xIQ", vol, heap + 2 * cb + 32, 0x82, usum, 3, len(upcase))
    mbr = bytearray(512)
    mbr[446:462] = struct.pack("<B3sB3sII", 0, b"\0\0\0", 0x07, b"\0\0\0", 2048, sectors)
    mbr[510:] = b"\x55\xaa"
    with open(path, "wb") as f:
        f.write(mbr + bytes(2048 * 512 - 512) + vol)


def exfat_disk_problem(path):
    """None if the volume is clean, every file's clusters are in the bitmap exactly once and nothing else is."""
    d = open(path, "rb").read()[2048 * 512:]
    cb = 512 << d[109]
    fat_off, _, heap_off, clusters, root = struct.unpack_from("<5I", d, 80)
    if struct.unpack_from("<H", d, 106)[0] & 2:
        return "volume still dirty"

    def cluster(c):
        o = heap_off * 512 + (c - 2) * cb
        return d[o:o + cb]
    used = {2: 0, 3: 0, 4: 0}
    raw, i = cluster(root), 0
    while i < len(raw) // 32 and raw[i * 32] != 0:
        if raw[i * 32] != 0x85:
            i += 1
            continue
        n = raw[i * 32 + 1] + 1
        entry_set = raw[i * 32:(i + n) * 32]
        s = 0
        for k, b in enumerate(entry_set):
            if k not in (2, 3):
                s = ((s >> 1 | (s & 1) << 15) + b) & 0xFFFF
        if s != struct.unpack_from("<H", entry_set, 2)[0]:
            return "bad checksum of the entry set at %d" % i
        flags, valid, first, length = entry_set[33], struct.unpack_from("<Q", entry_set, 40)[0], struct.unpack_from("<I", entry_set, 52)[0], struct.unpack_from("<Q", entry_set, 56)[0]
        c = first
        for _ in range(-(-length // cb)):
            if c in used:
                return "cluster %d used twice" % c
            used[c] = 1
            c = c + 1 if flags & 2 else struct.unpack_from("<I", d, fat_off * 512 + c * 4)[0]
        if length and not flags & 2 and c != 0xFFFFFFFF or valid > length:
            return "damaged chain or valid length"
        i += n
    bitmap = cluster(2)
    if {c for c in range(2, clusters + 2) if bitmap[(c - 2) // 8] >> ((c - 2) % 8) & 1} != set(used):
        return "the bitmap differs from the files"
    return None


def range_scenario(mount, wide):
    """(commands, expected (sha256, size) per check): writes, pokes and truncates, then the same after a remount."""
    files, steps, expected = {}, [f"mount {mount} -w"], []

    def checked(f):
        steps.extend([f"sha256 {f}", f"stat {f}"])
        expected.append((f, hashlib.sha256(bytes(files[f])).hexdigest(), len(files[f])))

    def write(f, t):
        files[f] = bytearray(t.encode() + b"\n")
        steps.append(f"write {f} {t}")
        checked(f)

    def poke(f, off, t):
        b = files[f]
        b.extend(b"\0" * (off + len(t) - len(b)))
        b[off:off + len(t)] = t.encode()
        steps.append(f"poke {f} {off} {t}")
        checked(f)

    def trunc(f, n):
        b = files[f]
        del b[n:]
        b.extend(b"\0" * (n - len(b)))
        steps.append(f"truncate {f} {n}")
        checked(f)
    if wide:  # 4 KiB clusters, two files side by side so that growing one has to give up its contiguity
        write("a.bin", "A" * 100)
        write("b.bin", "B" * 100)
        for k in range(1, 40):
            poke("a.bin", 100 * k + 1, ("a%02d" % k) * 33)
        trunc("a.bin", 8192)
        poke("a.bin", 4090, "0123456789ABCDEF")
        poke("b.bin", 4090, "boundary-crossing")
        poke("a.bin", 4096 * 3 + 5, "gap-write")
        poke("b.bin", 16000, "far")
        trunc("b.bin", 4096)
        trunc("b.bin", 4097)
        poke("a.bin", 8190, "xy")
        trunc("a.bin", 0)
        poke("a.bin", 4096, "after-empty")
        trunc("b.bin", 100000)
        poke("b.bin", 4096 * 10 - 3, "end-of-cluster")
    else:  # 512-byte clusters
        write("t.txt", "0123456789")
        poke("t.txt", 3, "ABC")
        trunc("t.txt", 4)
        write("big.txt", "x" * 100)
        for k in range(1, 13):
            poke("big.txt", 100 * k + 1, chr(65 + k) * 100)
        poke("big.txt", 510, "XYZW")
        poke("big.txt", 1020, "0123456789")
        poke("big.txt", 5000, "END")
        for n in (700, 3000, 1024, 1025, 0):
            trunc("big.txt", n)
        poke("big.txt", 0, "again")
        write("e.txt", "x")
        trunc("e.txt", 0)
        poke("e.txt", 1030, "Q")
        write("f.txt", "z" * 100)
        trunc("f.txt", 512)
        poke("f.txt", 512, "tail")
        trunc("f.txt", 1024)
    steps += ["umount", f"mount {mount}"]
    for f in files:
        steps.extend([f"sha256 {f}", f"stat {f}"])
        expected.append((f, hashlib.sha256(bytes(files[f])).hexdigest(), len(files[f])))
    first = next(iter(files))
    steps += [f"peek {first} 2 5", f"peek {first} 100000 5"]
    return steps, expected


exfat_disk = os.path.join(work, "exfat.img")
make_exfat_disk(exfat_disk)
for fs, disk, wide in (("FAT32", new_disk("range.img"), False), ("FAT32 (wide)", new_disk("range2.img"), True), ("exFAT", exfat_disk, False)):
    steps, expected = range_scenario("d0p1", wide or fs == "exFAT")  # exFAT clusters are 4 KiB too
    o = boot(attach["ahci"](os.path.basename(disk)), steps)
    shas = [m for text in o[:len(steps)] for m in re.findall(r"^([0-9a-f]{64})  /", text, re.M)]
    sizes = [int(m) for text in o[:len(steps)] for m in re.findall(r"file, (\d+) bytes", text)]
    ok = shas == [h for _, h, _ in expected] and sizes == [s for _, _, s in expected]
    check(f"{fs}: range I/O (peek, poke, truncate) matches the model", ok and "0 bytes" in o[len(steps) - 1])
    check(f"{fs}: structure after range I/O", exfat_disk_problem(disk) is None if fs == "exFAT" else disk_ok(disk))

print("FAILURES:" if failures else "all passed", ", ".join(failures))
sys.exit(1 if failures else 0)
