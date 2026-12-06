"""Secure Boot test: boots DerpOS on QEMU's SMM firmware with own test keys.

    python -I tools/sbtest.py <unsigned BOOTX64.EFI> <empty work dir>

Generates throwaway keys in the work dir (keep it outside the repository) and
enrolls them into a QEMU variable store file only. Needs openssl and
virt-fw-vars (Python package virt-firmware). Environment: QEMU_DIR, PORT,
OPENSSL, VIRT_FW_VARS. Everything runs headless.
"""
import os, shutil, socket, struct, subprocess, sys, time

tools = os.path.dirname(os.path.abspath(__file__))
efi, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
qemu = os.environ.get("QEMU_DIR", r"F:\qemu")
port = int(os.environ.get("PORT", "45881"))
openssl = os.environ.get("OPENSSL", "openssl")
virt_fw_vars = os.environ.get("VIRT_FW_VARS", "virt-fw-vars")
GUID = "6f1c2a52-5d0e-4a8b-9b53-0c3d9a1e7f10"  # owner of the test keys
failures = []


def path(name):
    return os.path.join(work, name)


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True,
                          env={**os.environ, "MSYS_NO_PATHCONV": "1"}).stdout


def check(name, ok):
    print(("PASS " if ok else "FAIL ") + name)
    if not ok:
        failures.append(name)


def sign(key, source, target):
    run(sys.executable, "-I", os.path.join(tools, "sign_efi.py"), "--key", path(key + ".key"),
        "--cert", path(key + ".pem"), source, "-o", target)


def boot(name, image, store, secure, commands):
    """Boots image; returns (serial output, whether QEMU exited by itself)."""
    esp = path(name)
    os.makedirs(os.path.join(esp, "EFI", "BOOT"))
    shutil.copy(image, os.path.join(esp, "EFI", "BOOT", "BOOTX64.EFI"))
    shutil.copy(store, path(name + ".vars.fd"))
    log = name + ".log"
    code = "edk2-x86_64-secure-code.fd" if secure else "edk2-x86_64-code.fd"
    machine = ["-machine", "q35,smm=on", "-global", "driver=cfi.pflash01,property=secure,value=on"] if secure \
        else ["-machine", "q35"]
    p = subprocess.Popen(
        [os.path.join(qemu, "qemu-system-x86_64.exe"), *machine, "-m", "512", "-smp", "4", "-net", "none",
         "-display", "none",
         "-chardev", f"socket,id=s0,host=127.0.0.1,port={port},server=on,wait=off,logfile={log}",
         "-serial", "chardev:s0",
         "-drive", "if=pflash,format=raw,unit=0,readonly=on,file=" + os.path.join(qemu, "share", code),
         "-drive", f"if=pflash,format=raw,unit=1,file={name}.vars.fd",
         "-drive", f"format=raw,file=fat:{name},if=none,id=boot,readonly=on",
         "-device", "virtio-blk-pci,drive=boot,bootindex=1"], cwd=work)
    data, exited = b"", False
    try:
        for _ in range(40):
            time.sleep(0.25)
            try:
                s = socket.create_connection(("127.0.0.1", port))
                break
            except OSError:
                pass
        s.settimeout(0.2)

        def until(marks, seconds):
            nonlocal data
            start, end = len(data), time.time() + seconds
            while time.time() < end and p.poll() is None:
                try:
                    data += s.recv(65536)
                except OSError:
                    time.sleep(0.05)
                if any(m in data[start:] for m in marks):
                    return True
            return False

        # a prompt, or the firmware giving up on the image
        until([b"derp> ", b"Access Denied", b"Security Violation"], 90)
        if b"derp> " in data:
            for command in commands:
                s.sendall((command + "\r").encode())
                if command == "shutdown":
                    try:
                        p.wait(30)
                        exited = True
                    except subprocess.TimeoutExpired:
                        pass
                    break
                until([b"derp> "], 90)
        else:
            until([b"derp> "], 8)  # must not appear
    finally:
        p.kill()  # only the process started here
        p.wait()
    with open(path(log), "rb") as f:
        return f.read().decode("cp437", "replace").replace("\r", ""), exited


os.makedirs(work, exist_ok=True)
if os.listdir(work):
    sys.exit(f"{work} is not empty")
for key in ("PK", "KEK", "db", "other"):
    run(openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "30",
        "-subj", f"/CN=DerpOS test {key}/", "-keyout", path(key + ".key"), "-out", path(key + ".pem"))
empty = os.path.join(qemu, "share", "edk2-i386-vars.fd")
enrolled = path("enrolled.vars.fd")
run(virt_fw_vars, "-i", empty, "-o", enrolled, "--set-pk", GUID, path("PK.pem"),
    "--add-kek", GUID, path("KEK.pem"), "--add-db", GUID, path("db.pem"), "--secure-boot")

sign("db", efi, path("signed.efi"))
sign("other", efi, path("otherkey.efi"))
image = bytearray(open(path("signed.efi"), "rb").read())
pe = struct.unpack_from("<I", image, 0x3C)[0]
optional = pe + 24
text = optional + struct.unpack_from("<H", image, pe + 20)[0]  # first section header
assert image[text:text + 5] == b".text"
size, start = struct.unpack_from("<II", image, text + 16)
image[start + size - 1] ^= 1  # padding at the end of the code: harmless if it ran
open(path("tampered.efi"), "wb").write(image)

o, exited = boot("signed", path("signed.efi"), enrolled, True,
                 ["secureboot", "cpus", "reboot", "secureboot", "shutdown"])
check("signed image boots with Secure Boot", "Secure Boot: enabled" in o and "CPU 3:" in o)
check("reboot comes back up", o.count(" (x86-64, UEFI, Rust) ") == 2 and o.count("derp> secureboot") == 2)
check("shutdown powers the machine off", exited)
for name, file in (("unsigned", efi), ("tampered", path("tampered.efi")), ("otherkey", path("otherkey.efi"))):
    o, _ = boot(name, file, enrolled, True, [])
    check(f"{name} image is refused", "(x86-64, UEFI, Rust)" not in o and ("Access Denied" in o or "Security Violation" in o))
o, _ = boot("setupmode", efi, empty, True, ["secureboot"])
check("unsigned image boots in setup mode", "Secure Boot: disabled (setup mode" in o)
o, exited = boot("plain", path("signed.efi"), empty, False, ["secureboot", "shutdown"])
check("signed image boots on firmware without Secure Boot", "derp> secureboot\nSecure Boot: " in o and exited)

print("FAILURES:" if failures else "all passed", ", ".join(failures))
sys.exit(1 if failures else 0)
