"""Boots DerpOS headless in QEMU and drives it: serial commands, keys, mouse,
screenshots.

    python -I driver.py --work <empty dir> [options] step [step ...]

steps:
    cmd:<line>      type a line on the serial console, wait for the next prompt
    type:<line>     type a line without waiting (e.g. "gui")
    expect:<text>   fail unless the serial output so far contains <text>
    shot:<name>     screenshot to <shots dir>/<name>.png
    move:<x>,<y>    move the mouse to screen position x,y (desktop only)
    click           left click
    down / up       hold and release the left button (drags)
    key:<name>      QEMU key name, e.g. esc
    wait:<seconds>

Paths come from the environment: QEMU, OVMF_CODE, OVMF_VARS (default: F:\\qemu on
Windows, the Debian/Ubuntu packages elsewhere). The disk is a fresh image from
tools/mkdisk.py unless --disk is given (it is copied, never modified).
Exit code 0 only if every step succeeded and the kernel did not panic.
"""
import argparse, os, shutil, socket, struct, subprocess, sys, time, zlib

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
WINDOWS = os.name == "nt"
QEMU = os.environ.get("QEMU", r"F:\qemu\qemu-system-x86_64.exe" if WINDOWS else "qemu-system-x86_64")
CODE = os.environ.get("OVMF_CODE", r"F:\qemu\share\edk2-x86_64-code.fd" if WINDOWS else "/usr/share/OVMF/OVMF_CODE_4M.fd")
VARS = os.environ.get("OVMF_VARS", r"F:\qemu\share\edk2-i386-vars.fd" if WINDOWS else "/usr/share/OVMF/OVMF_VARS_4M.fd")

parser = argparse.ArgumentParser()
parser.add_argument("--work", required=True)
parser.add_argument("--shots", help="default: <work>")
parser.add_argument("--efi", default=os.path.join(ROOT, "kernel", "target", "x86_64-unknown-uefi", "release", "derpos.efi"))
parser.add_argument("--disk", help="raw image to attach (a copy is used)")
parser.add_argument("--smp", default="4")
parser.add_argument("--mem", default="512", help="RAM in MiB")
parser.add_argument("--cpu", help="QEMU CPU model, e.g. max (RDRAND, AVX); needed for https")
parser.add_argument("--sound", help="attach an HDA sound card that records what is played to this WAV file")
parser.add_argument("--gdb", type=int, help="open QEMU's debug port (gdbstub) on this TCP port, for lldb: gdb-remote 127.0.0.1:<port>")
parser.add_argument("--nvme4k", action="store_true", help="attach the disk as NVMe with 4096-byte sectors")
parser.add_argument("--net", action="store_true", help="attach an e1000 on QEMU's user network")
parser.add_argument("--nic", default="e1000", help="network card model with --net (e1000 or virtio-net-pci)")
parser.add_argument("--port", type=int, default=0, help="serial port; the monitor uses the next one (default: a free pair)")
parser.add_argument("steps", nargs="*")
args = parser.parse_args()
if not args.port:
    for _ in range(200):
        a1, b1 = socket.socket(), socket.socket()
        try:
            a1.bind(("127.0.0.1", 0))
            candidate = a1.getsockname()[1]
            b1.bind(("127.0.0.1", candidate + 1))
            args.port = candidate
            break
        except OSError:
            continue
        finally:
            a1.close()
            b1.close()

work = os.path.abspath(args.work)
shots = os.path.abspath(args.shots or work)
os.makedirs(os.path.join(work, "esp", "EFI", "BOOT"), exist_ok=True)
os.makedirs(shots, exist_ok=True)
shutil.copy(args.efi, os.path.join(work, "esp", "EFI", "BOOT", "BOOTX64.EFI"))
shutil.copy(VARS, os.path.join(work, "vars.fd"))
disk = os.path.join(work, "disk.img")
if os.path.exists(disk):
    os.remove(disk)
if args.disk:
    shutil.copy(args.disk, disk)
else:
    subprocess.run([sys.executable, "-I", os.path.join(ROOT, "tools", "mkdisk.py"), disk], check=True,
                   capture_output=True)

qemu = subprocess.Popen(
    [QEMU, "-machine", "q35", "-m", args.mem, "-smp", args.smp, *(["-cpu", args.cpu] if args.cpu else []), *(["-netdev", "user,id=n0", "-device", args.nic + ",netdev=n0"] if args.net else ["-net", "none"]), "-display", "none", *(["-gdb", f"tcp:127.0.0.1:{args.gdb}"] if args.gdb else []), *(["-audiodev", "wav,id=snd0,path=" + os.path.abspath(args.sound), "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0"] if args.sound else []),
     "-serial", f"tcp:127.0.0.1:{args.port},server=on,wait=off",
     "-monitor", f"tcp:127.0.0.1:{args.port + 1},server=on,wait=off",
     "-drive", "if=pflash,format=raw,readonly=on,file=" + CODE, "-drive", "if=pflash,format=raw,file=vars.fd",
     "-drive", "format=raw,file=fat:esp,if=none,id=boot,readonly=on",
     "-device", "virtio-blk-pci,drive=boot,bootindex=1",
     "-drive", "format=raw,file=disk.img,if=none,id=d1"] + (["-device", "nvme,drive=d1,serial=derp4k,logical_block_size=4096,physical_block_size=4096"] if args.nvme4k else ["-device", "ide-hd,drive=d1,bus=ide.1"]), cwd=work)


def connect(port):
    for _ in range(60):
        time.sleep(0.25)
        try:
            s = socket.create_connection(("127.0.0.1", port))
            s.settimeout(0.1)
            return s
        except OSError:
            pass
    raise SystemExit("cannot connect to QEMU")


def read(s):
    try:
        return s.recv(65536)
    except OSError:
        return b""


log = b""


def until(mark, seconds=90):
    """Reads until `mark` appears in new output."""
    global log
    start, end = len(log), time.time() + seconds
    while time.time() < end:
        log += read(serial)
        if mark in log[start:]:
            return True
    return False


def monitor(command, wait=0.08):
    mon.sendall((command + "\n").encode())
    time.sleep(wait)
    while read(mon):
        pass


def send(line):
    for byte in (line + "\r").encode("utf-8"):
        serial.sendall(bytes([byte]))
        time.sleep(0.01)


def screenshot(name):
    ppm = os.path.join(work, "shot.ppm")
    if os.path.exists(ppm):
        os.remove(ppm)
    monitor("screendump shot.ppm", 1.0)
    _, size, _, rgb = open(ppm, "rb").read().split(b"\n", 3)
    w, h = map(int, size.split())
    rows = b"".join(b"\0" + rgb[y * w * 3:(y + 1) * w * 3] for y in range(h))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    path = os.path.join(shots, name + ".png")
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
                           + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))
    print("screenshot", path)
    return w, h


failed = None
try:
    serial = connect(args.port)
    mon = connect(args.port + 1)
    if not until(b"derp> ", 120):
        failed = "no shell prompt"
    pointer = None
    for step in args.steps:
        if failed:
            break
        kind, _, value = step.partition(":")
        if kind == "cmd":
            send(value)
            if not until(b"derp> "):
                failed = "no prompt after " + value
        elif kind == "type":
            send(value)
            time.sleep(1.5)
        elif kind == "expect":
            until(value.encode(), 5)
            if value.encode() not in log:
                failed = "missing output: " + value
        elif kind == "shot":
            screenshot(value)
        elif kind == "move":
            if pointer is None:  # the pointer starts in the middle of the screen
                w, h = screenshot("first-move")
                pointer = [w // 2, h // 2]
            x, y = map(int, value.split(","))
            while pointer != [x, y]:
                dx = max(-100, min(100, x - pointer[0]))
                dy = max(-100, min(100, y - pointer[1]))
                monitor(f"mouse_move {dx} {dy}")
                pointer = [pointer[0] + dx, pointer[1] + dy]
            time.sleep(0.3)
        elif kind == "click":
            monitor("mouse_button 1", 0.2)
            monitor("mouse_button 0", 0.6)
        elif kind in ("down", "up"):
            monitor("mouse_button " + ("1" if kind == "down" else "0"), 0.3)
        elif kind == "key":
            monitor("sendkey " + value, 0.5)
        elif kind == "wait":
            time.sleep(float(value))
        else:
            failed = "unknown step " + step
    log += read(serial)
finally:
    qemu.kill()
    qemu.wait()
text = log.decode("utf-8", "replace").replace("\r", "")
start = text.find("DerpOS")
print(text[max(start, 0):])
if "kernel panic" in text or "CPU exception 14" in text:
    failed = failed or "the kernel crashed"
print("FAILED: " + failed if failed else "OK")
sys.exit(1 if failed else 0)
