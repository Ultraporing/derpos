"""Runs shell commands in a small real Linux (Alpine) under QEMU's software emulation, to make test images with
the real tools (mkfs.ext4, mkfs.xfs, mkfs.btrfs, e2fsck, xfs_repair, ...) and to check what DerpOS wrote. No hardware
virtualization is needed (QEMU's TCG), and everything stays in the project folder (.scratch/linux).

    python -I tools/linuxvm.py [--disk image] [--pkg e2fsprogs,sfdisk] 'command' ['command' ...]

The disk image (a raw file, attached as the second IDE drive, seen as /dev/sda in the VM) is changed in place.
Each command's output is printed, the exit code of the last failing command is the exit code of this script.
The first run downloads the Alpine ISO (about 70 MB) and the packages in the VM come from Alpine's mirror
over QEMU's user network. Free, local.
"""
import argparse, hashlib, os, re, shutil, socket, subprocess, sys, time, urllib.request

root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
cache = os.path.join(root, ".scratch", "linux")
qemu_dir = os.environ.get("QEMU_DIR", r"F:\qemu")
BASE = "https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/x86_64/"

ap = argparse.ArgumentParser()
ap.add_argument("--disk")
ap.add_argument("--pkg", default="e2fsprogs", help="comma separated Alpine packages")
ap.add_argument("--mem", default="1024")
ap.add_argument("commands", nargs="+")
args = ap.parse_args()
os.makedirs(cache, exist_ok=True)

END = re.compile(rb"__END__(\d+)\r?\n")


def fetch(url, path):
    with urllib.request.urlopen(url, timeout=120) as r, open(path, "wb") as f:
        shutil.copyfileobj(r, f)


def prepare():
    iso = os.path.join(cache, "alpine-virt.iso")
    if not os.path.exists(iso):
        index = urllib.request.urlopen(BASE + "latest-releases.yaml", timeout=60).read().decode()
        block = re.search(r"file: (alpine-virt-[\d.]+-x86_64\.iso)\n(?:.*\n)*?\s+sha256: (\w+)", index)
        name, digest = block.group(1), block.group(2)
        print("downloading", name, flush=True)
        fetch(BASE + name, iso + ".part")
        if hashlib.sha256(open(iso + ".part", "rb").read()).hexdigest() != digest:
            raise SystemExit("checksum of the Alpine ISO does not match")
        os.replace(iso + ".part", iso)
    if not os.path.exists(os.path.join(cache, "vmlinuz-virt")):
        seven = r"C:\Program Files\7-Zip\7z.exe"
        subprocess.run([seven, "e", "-y", "-o" + cache, iso, "boot/vmlinuz-virt", "boot/initramfs-virt"], check=True, capture_output=True)
    return iso


iso = prepare()
with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
cmd = [os.path.join(qemu_dir, "qemu-system-x86_64.exe"), "-m", args.mem, "-smp", "2", "-display", "none",
       "-serial", f"tcp:127.0.0.1:{port},server=on,wait=off", "-nic", "user,model=e1000",
       "-cdrom", iso, "-kernel", os.path.join(cache, "vmlinuz-virt"), "-initrd", os.path.join(cache, "initramfs-virt"),
       "-append", "console=ttyS0 modules=loop,squashfs,sd-mod,sr_mod,cdrom,isofs,ata_piix,e1000 quiet"]
if args.disk:
    cmd += ["-drive", f"format=raw,file={os.path.abspath(args.disk)},if=none,id=t", "-device", "ide-hd,drive=t,bus=ide.1"]
env = dict(os.environ, TEMP=os.path.join(root, ".scratch", "tmp"))
os.makedirs(env["TEMP"], exist_ok=True)
vm = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
log = b""
code = 0
try:
    for _ in range(60):
        time.sleep(0.25)
        try:
            sock = socket.create_connection(("127.0.0.1", port))
            break
        except OSError:
            pass
    sock.settimeout(0.5)

    def wait_for(done, seconds, what):
        """Reads until done(new output) is true; returns the new output."""
        global log
        start, end = len(log), time.time() + seconds
        while time.time() < end:
            try:
                log += sock.recv(65536)
            except socket.timeout:
                pass
            if done(log[start:]):
                return log[start:]
        raise SystemExit(f"timeout waiting for {what}; last output:\n" + log[-800:].decode(errors="replace"))

    wait_for(lambda t: b"login:" in t, 600, "the login prompt")
    sock.sendall(b"root\n")
    wait_for(lambda t: b"# " in t, 60, "the shell")

    def run(line, seconds=900):
        global code
        # the quotes inside the marker keep the typed command line (echoed by the terminal) from matching it
        sock.sendall((line + '; echo __E""ND__$?\n').encode())
        text = wait_for(lambda t: END.search(t) is not None, seconds, repr(line))
        found = END.search(text)
        out = text[:found.start()].decode(errors="replace").replace("\r", "")
        print("\n".join(l for l in out.splitlines() if l.strip() != line.strip()), flush=True)
        if int(found.group(1)):
            code = int(found.group(1))

    run("ip link set eth0 up; udhcpc -i eth0 -q -n >/dev/null 2>&1; echo net=$?")
    run("echo https://dl-cdn.alpinelinux.org/alpine/latest-stable/main > /etc/apk/repositories; apk add -q " + " ".join(args.pkg.split(",")) + " 2>&1 | tail -3")
    for line in args.commands:
        run(line)
    sock.sendall(b"poweroff\n")
    sys.exit(code)
finally:
    vm.kill()
