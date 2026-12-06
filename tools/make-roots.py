"""Builds kernel/src/roots.bin from Mozilla's root list (https://curl.se/docs/caextract.html).

usage: python make-roots.py cacert.pem kernel/src/roots.bin

Keeps the roots whose key DerpOS can check (RSA, ECDSA P-256 and P-384). The
file is a sequence of (4 byte big endian length, DER certificate). The list is
Mozilla's, under the Mozilla Public License 2.0.
"""
import base64, re, subprocess, sys

pem = open(sys.argv[1], encoding="ascii", errors="ignore").read()
blocks = re.findall(r"-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----", pem, re.S)
kept, skipped = [], []
for block in blocks:
    der = base64.b64decode("".join(block.split()))
    text = subprocess.run(["openssl", "x509", "-inform", "DER", "-noout", "-text", "-subject"], input=der,
                          capture_output=True, check=True).stdout.decode()
    name = re.search(r"subject=(.*)", text).group(1).strip()
    if "rsaEncryption" in text:
        bits = int(re.search(r"Public-Key: \((\d+) bit\)", text).group(1))
        ok = bits >= 2048
    else:
        ok = "prime256v1" in text or "secp384r1" in text
    (kept if ok else skipped).append((name, der))
with open(sys.argv[2], "wb") as out:
    for _, der in kept:
        out.write(len(der).to_bytes(4, "big") + der)
print(f"{len(kept)} roots kept, {len(skipped)} skipped ({', '.join(n for n, _ in skipped)[:300]})")
