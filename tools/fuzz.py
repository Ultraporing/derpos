"""Fuzzes the disk parsers: damages a disk image in random places and lets DerpOS mount and walk every
partition. A foreign disk is hostile input, so no damage may panic or hang the kernel.

    python -I tools/fuzz.py <image> [rounds] [seed] [work dir]

Each round copies the image, overwrites a few random bytes in sectors that hold data (zero sectors are
skipped, they carry no metadata), boots, mounts every partition read-only and lists, finds and sums it up.
A round fails when the kernel panics, the prompt does not come back, or QEMU dies; the damaged image is kept as
<work>/fail-<seed>-<round>.img so it can be replayed with the run-derpos driver. Free, local, no network.
"""
import os, random, re, shutil, subprocess, sys

root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
driver = os.path.join(root, ".claude", "skills", "run-derpos", "driver.py")
image = sys.argv[1]
rounds = int(sys.argv[2]) if len(sys.argv) > 2 else 10
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
work = os.path.abspath(sys.argv[4] if len(sys.argv) > 4 else os.path.join(root, ".scratch", "fuzz"))
os.makedirs(work, exist_ok=True)

size = os.path.getsize(image)
with open(image, "rb") as f:
    sectors = [n for n in range(size // 512) if any(f.seek(n * 512) or f.read(512))]
print(f"seed {seed}: {len(sectors)} sectors with data in {image}")


def run(disk, steps, tag):
    wd = os.path.join(work, tag)
    shutil.rmtree(wd, ignore_errors=True)
    os.makedirs(wd)
    r = subprocess.run([sys.executable, "-I", driver, "--work", wd, "--disk", disk] + steps,
                       capture_output=True, timeout=600, env=dict(os.environ, TEMP=os.path.join(root, ".scratch", "tmp")))
    return r.returncode, r.stdout.decode(errors="replace")


os.makedirs(os.path.join(root, ".scratch", "tmp"), exist_ok=True)
code, out = run(image, ["cmd:lsblk"], "probe")
volumes = sorted(set(re.findall(r"\b(d\d+p\d+)\b", out)))
print("volumes:", " ".join(volumes))
failures = 0
rng = random.Random(seed)
for n in range(rounds):
    disk = os.path.join(work, "damaged.img")
    shutil.copyfile(image, disk)
    with open(disk, "r+b") as f:
        for _ in range(rng.randint(1, 6)):
            sector = rng.choice(sectors)
            for _ in range(rng.randint(1, 8)):
                f.seek(sector * 512 + rng.randrange(512))
                f.write(bytes([rng.choice([0, 0xFF, 0x80, 0x7F, rng.randrange(256)])]))
    steps = []
    for v in volumes:
        steps += [f"cmd:mount {v}", "cmd:ls", "cmd:find /", "cmd:du /", "cmd:umount"]
    steps.append("cmd:echo fuzz-alive")
    try:
        code, out = run(disk, steps, "round")
    except subprocess.TimeoutExpired:
        code, out = 1, "timeout"
    bad = code != 0 or "kernel panic" in out or "fuzz-alive" not in out
    print(f"round {n}: {'FAIL' if bad else 'ok'}")
    if bad:
        failures += 1
        keep = os.path.join(work, f"fail-{seed}-{n}.img")
        shutil.copyfile(disk, keep)
        print("   kept", keep)
        for line in out.splitlines():
            if "panic" in line or "FAILED" in line or "fault" in line.lower():
                print("   ", line.strip()[:200])
print(f"{failures} of {rounds} rounds failed (seed {seed})")
sys.exit(1 if failures else 0)
