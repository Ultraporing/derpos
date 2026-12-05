"""Regression test: boots a build in QEMU and checks shell output.

    python -I tools/regress.py <build dir> <empty work dir> [linuxwin.img]

The optional image is a disk made by real Linux tools (NTFS p1, ext4 p2).
QEMU_DIR and PORT can be overridden. Everything runs headless.
"""
import os, shutil, socket, subprocess, sys, time

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
build, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
image = os.path.abspath(sys.argv[3]) if len(sys.argv) > 3 else None
qemu = os.environ.get("QEMU_DIR", r"F:\qemu")
port = int(os.environ.get("PORT", "45700"))
mkdisk = os.path.join(root, "tools", "mkdisk.py")
failures = []


def check(name, ok):
    print(("PASS " if ok else "FAIL ") + name)
    if not ok:
        failures.append(name)


def boot(extra, steps):
    """steps: list of (command or number of seconds to wait); returns outputs per command."""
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
            return log[start:].decode("cp437", "replace").replace("\r", "")

        until(b"derp> ", 90)
        for step in steps:
            if isinstance(step, (int, float)):
                time.sleep(step)
                continue
            s.sendall((step + "\r").encode("cp437"))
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
              "cat new.txt", "cat docs/copy.txt", "cat hello.txt", "ls"])
    check(f"{kind}: FAT32 write and re-read",
          "written by DerpOS" in o[8] and "Hello from FAT32!" in o[9] and "overwritten" in o[10]
          and "tmp.txt" not in o[11].lower())
    check(f"{kind}: FAT32 structure", disk_ok(disk))

o = boot([], ["cpus", "threadtest"])
check("four CPUs started", "CPU 3: APIC id 3" in o[0])
check("threads on all CPUs", "threadtest: OK" in o[1] and "4 CPU(s) used" in o[1])

o = boot([], ["selftest"])
check("checksum and compression selftest", "selftest: 23 of 23 passed" in o[0])

disk = new_disk("derpfs.img")
o = boot(attach["ahci"](os.path.basename(disk)),
         ["mkfs d0p2 --force", "mount d0p2 -w", "mkdir d", "write d/a.txt kept", "cp d/a.txt b.txt",
          "rm d/a.txt", "mount d0p2", "cat b.txt", "ls d"])
check("DerpFS: write and re-read", "kept" in o[7] and "a.txt" not in o[8])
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

print("FAILURES:" if failures else "all passed", ", ".join(failures))
sys.exit(1 if failures else 0)
