#!/usr/bin/env python3
"""The card files of every public Rockbox package, for rockslop to know its
own by (src/device/leftovers.rs): packaging/released.py SUMS... -o
assets/rockbox/released.bin

SUMS are packages' SHA256SUMS files (the second member of each .tar.xz).
Cards set up by a rockslop from before 2026-12-29 have no list of what it put
there. A newer one leaves a list, so this table only has to grow by the
packages an older rockslop may have installed: run it before a release of
rockslop, over all the public packages.

Each record is 12 bytes, sorted: the first 4 of the lower-case path's SHA-256,
then the first 8 of the file's."""
import argparse
import hashlib

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("sums", nargs="+")
ap.add_argument("-o", required=True)
a = ap.parse_args()
out = set()
for name in a.sums:
    with open(name, encoding="utf-8") as f:
        for line in f:
            digest, _, member = line.rstrip("\n").partition("  ")
            if member.startswith("card/.rockbox/"):
                path = member[len("card/"):].lower().encode()
                out.add(hashlib.sha256(path).digest()[:4] + bytes.fromhex(digest)[:8])
with open(a.o, "wb") as f:
    f.write(b"".join(sorted(out)))
print(f"{len(out)} files")
