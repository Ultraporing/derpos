"""Signs a UEFI executable for Secure Boot (Authenticode, RSA, SHA-256).

    python -I tools/sign_efi.py --key db.key --cert db.pem IN.EFI [-o OUT.EFI]

Without -o the file is signed in place; an existing signature is replaced.
The key is an unencrypted PEM RSA key (PKCS#8 or PKCS#1), the certificate a
PEM X.509 certificate. Python standard library only. Keep keys out of the
repository. The signing arithmetic is not constant time: sign only on a
machine you trust. See docs/secureboot.md.
"""
import argparse, base64, hashlib, re, struct, sys


# ---- DER ----

def der(tag, *parts):
    body = b"".join(parts)
    n = len(body)
    if n < 128:
        return bytes([tag, n]) + body
    size = n.to_bytes((n.bit_length() + 7) // 8, "big")
    return bytes([tag, 0x80 | len(size)]) + size + body


def seq(*parts):
    return der(0x30, *parts)


def integer(v):
    return der(0x02, v.to_bytes(v.bit_length() // 8 + 1, "big"))


def octets(b):
    return der(0x04, b)


def oid(text):
    a, b, *rest = (int(x) for x in text.split("."))
    out = bytearray([40 * a + b])
    for v in rest:
        chunk = [v & 0x7F]
        while v := v >> 7:
            chunk.append(0x80 | v & 0x7F)
        out += bytes(reversed(chunk))
    return der(0x06, bytes(out))


def items(data):
    """The elements of a DER sequence body as (tag, body, whole element)."""
    out, at = [], 0
    while at < len(data):
        n, head = data[at + 1], 2
        if n & 0x80:
            head += n & 0x7F
            n = int.from_bytes(data[at + 2:at + head], "big")
        out.append((data[at], data[at + head:at + head + n], data[at:at + head + n]))
        at += head + n
    return out


NULL = b"\x05\x00"
SHA256 = seq(oid("2.16.840.1.101.3.4.2.1"), NULL)
RSA = seq(oid("1.2.840.113549.1.1.1"), NULL)
SPC_INDIRECT_DATA = oid("1.3.6.1.4.1.311.2.1.4")


# ---- keys ----

def pem(path, kinds):
    text = open(path, "r", encoding="ascii", errors="replace").read()
    for kind in kinds:
        m = re.search(f"-----BEGIN {kind}-----(.*?)-----END {kind}-----", text, re.S)
        if m:
            return kind, base64.b64decode("".join(m[1].split()))
    sys.exit(f"{path}: no PEM block of type {' or '.join(kinds)}")


def load_key(path):
    kind, data = pem(path, ["PRIVATE KEY", "RSA PRIVATE KEY"])
    fields = items(items(data)[0][1])
    if kind == "PRIVATE KEY":  # PKCS#8 wraps PKCS#1
        if oid("1.2.840.113549.1.1.1") not in fields[1][2]:
            sys.exit(f"{path}: not an RSA key")
        fields = items(items(fields[2][1])[0][1])
    n, e, d = (int.from_bytes(f[1], "big") for f in fields[1:4])
    return n, e, d


def load_cert(path):
    """Returns the certificate, its issuer name and its serial number element."""
    cert = pem(path, ["CERTIFICATE"])[1]
    tbs = items(items(items(cert)[0][1])[0][1])
    if tbs[0][0] == 0xA0:  # explicit version
        tbs = tbs[1:]
    return cert, tbs[2][2], tbs[0][2]


def rsa_sign(key, message):
    """PKCS#1 v1.5 with SHA-256."""
    n, e, d = key
    size = (n.bit_length() + 7) // 8
    info = seq(SHA256, octets(hashlib.sha256(message).digest()))
    block = b"\x00\x01" + b"\xff" * (size - len(info) - 3) + b"\x00" + info
    signature = pow(int.from_bytes(block, "big"), d, n)
    if pow(signature, e, n) != int.from_bytes(block, "big"):
        sys.exit("signing failed: inconsistent key")
    return signature.to_bytes(size, "big")


# ---- PE ----

def layout(image):
    """Offsets of the checksum and certificate directory entry, and the sections."""
    if image[:2] != b"MZ":
        sys.exit("not a PE file")
    pe = struct.unpack_from("<I", image, 0x3C)[0]
    if image[pe:pe + 4] != b"PE\0\0":
        sys.exit("not a PE file")
    count, optional_size = struct.unpack_from("<H", image, pe + 6)[0], struct.unpack_from("<H", image, pe + 20)[0]
    optional = pe + 24
    if struct.unpack_from("<H", image, optional)[0] != 0x20B:
        sys.exit("not a PE32+ file")
    if struct.unpack_from("<I", image, optional + 108)[0] < 5:
        sys.exit("no certificate table entry in the PE header")
    header_size = struct.unpack_from("<I", image, optional + 60)[0]
    sections = []
    for i in range(count):
        size, start = struct.unpack_from("<II", image, optional + optional_size + 40 * i + 16)
        if size:
            sections.append((start, size))
    return optional + 64, optional + 112 + 4 * 8, header_size, sorted(sections)


def pe_hash(image):
    """The Authenticode digest of an image without a certificate table."""
    checksum, directory, header_size, sections = layout(image)
    h = hashlib.sha256()
    h.update(image[:checksum])
    h.update(image[checksum + 4:directory])
    h.update(image[directory + 8:header_size])
    done = header_size
    for start, size in sections:
        if start != done or start + size > len(image):
            sys.exit("unsupported section layout (gap, overlap or truncated file)")
        h.update(image[start:start + size])
        done += size
    h.update(image[done:])
    return h.digest()


def strip(image):
    directory = layout(image)[1]
    start, size = struct.unpack_from("<II", image, directory)
    if size:
        if start + size != len(image):
            sys.exit("existing signature is not at the end of the file")
        del image[start:]
        struct.pack_into("<II", image, directory, 0, 0)


def signature_block(digest, key, cert, issuer, serial):
    obsolete = "<<<Obsolete>>>".encode("utf-16-be")
    pe_data = seq(der(0x03, b"\x00"), der(0xA0, der(0xA2, der(0x80, obsolete))))
    content = seq(seq(oid("1.3.6.1.4.1.311.2.1.15"), pe_data), seq(SHA256, octets(digest)))
    # The signed digest covers the value of the content, without tag and length.
    value = items(content)[0][1]
    attributes = sorted([
        seq(oid("1.2.840.113549.1.9.3"), der(0x31, SPC_INDIRECT_DATA)),
        seq(oid("1.2.840.113549.1.9.4"), der(0x31, octets(hashlib.sha256(value).digest()))),
    ])
    signer = seq(
        integer(1), seq(issuer, serial), SHA256,
        der(0xA0, *attributes),  # signed as a SET, stored as [0]
        RSA, octets(rsa_sign(key, der(0x31, *attributes))))
    signed = seq(integer(1), der(0x31, SHA256), seq(SPC_INDIRECT_DATA, der(0xA0, content)),
                 der(0xA0, cert), der(0x31, signer))
    return seq(oid("1.2.840.113549.1.7.2"), der(0xA0, signed))


def sign(image, key, cert, issuer, serial):
    image = bytearray(image)
    strip(image)
    image += bytes(-len(image) % 8)
    block = signature_block(pe_hash(image), key, cert, issuer, serial)
    block += bytes(-len(block) % 8)
    table = struct.pack("<IHH", 8 + len(block), 0x0200, 0x0002) + block  # WIN_CERTIFICATE, PKCS#7
    struct.pack_into("<II", image, layout(image)[1], len(image), len(table))
    return bytes(image + table)


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--key", required=True)
    p.add_argument("--cert", required=True)
    p.add_argument("image")
    p.add_argument("-o", "--output")
    a = p.parse_args()
    signed = sign(open(a.image, "rb").read(), load_key(a.key), *load_cert(a.cert))
    with open(a.output or a.image, "wb") as f:
        f.write(signed)
    print(f"signed {a.output or a.image} ({len(signed)} bytes)")


if __name__ == "__main__":
    main()
