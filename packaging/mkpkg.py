#!/usr/bin/env python3
"""Build a rockslop release package: a plain .tar.xz.

    MANIFEST              format=N, target=..., metadata, expect= lines;
                          lang_ids= and lang_slot= from the card's
                          .rockbox/rockbox-info.txt when the build has a
                          language slot (rockslop then offers its languages)
    SHA256SUMS            sha256sum format, one line per file below
    flash/0x0000e000.bin  a flash image, written at the offset in its name
    card/.rockbox/...     the SD card tree, copied to the card root

Usage (run from anywhere; paths are ordinary paths):

  YP3, from a rockbox-yp3 release build (yp3dev/distro.sh):
    mkpkg.py yp3 --elf build/distro/build/rockbox.elf \\
        --codecs build/distro/build/lib/rbcodec/codecs/xip/codecs.flash \\
        --card build/distro/card --version 4.0-yp3 -o rockbox-yp3-4.0.tar.xz

    The ELF is placed into an erased image by yp3dev/package.py (found next
    to this checkout, or pass --placer), so no stock byte goes in the
    package. Its expect= lines are YP3_BOOT: the flasher refuses a player
    whose bootloader or partition table differs. Where the codecs go is
    read from the ELF. --base FILE (a 2 MiB flash
    image) is optional and only checked against YP3_BOOT.

  TS17, from a flat binary (objcopy -O binary of rockbox.elf) or the ELF:
    mkpkg.py ts17 --bin rockbox.bin --card CARD --version V -o out.tar.xz
    mkpkg.py ts17 --elf rockbox.elf --card CARD --version V -o out.tar.xz

  TS28: the TS17's rules (same chip, layout and stub), its own target:
    mkpkg.py ts28 --bin rockbox.bin --card CARD --version V -o out.tar.xz

  YP4, M7, D30 (SL6806): a flat image, written at the board's FIRM (the
  first entry of its boot header's table: 0x10000 on the YP4 and D30,
  0xc000 on the M7). It ends before 0x3e0000: the player's model flag is
  at 0x3f7000 and stock's TONE above it. rockslop also
  checks it against each unit's own table before writing:
    mkpkg.py yp4 --bin rockbox.bin --card CARD --version V -o out.tar.xz

    The image's first sector is the rescue stub, frozen for good: it must
    hash to TS17_RESCUE_SHA256, and is left out (rockslop carries its own
    copy and writes it once, where a player has none). The package holds
    Rockbox alone, at NOR 0x15000, with vectors the stub accepts.

  Anything else:
    mkpkg.py raw --target yp3 --flash 0xE000:image.bin [--flash ...] \\
        [--expect 0:0xE000:base.bin] [--card DIR] --version V -o out.tar.xz

--fast uses xz preset 6 instead of 9e (for test builds).
"""
import argparse
import datetime
import hashlib
import io
import lzma
import os
import struct
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
# The package layout's version (rockslop's pkg::FORMAT): bump both together
# when a flasher that ignored a change would do the wrong thing.
# rockslop refuses formats it doesn't read
FORMAT = 2  # 2: TS17 Rockbox at 0x15000, no stub
FORMAT_LAYOUT = 4  # 4: a layout= (3 is not in this rockslop: it refuses it)
# the boards of each target (rockslop's device::board), for --boards
BOARDS = {"yp3": ("yp3", "yp3-s", "yp3-a", "yp3-v", "yp3-c", "yp3-a2", "yp3-m800", "yp3-b27", "yp3-t28m", "yp3-t24m"), "yp3mp230": ("yp3-mp230",), "ts17": ("ts17",), "ts28": ("ts28",),
          "yp4": ("yp4",), "m7": ("m7",), "d30": ("d30",)}
YP3_IMAGE = 2 * 1024 * 1024
YP3_FIRM = 0xE000                   # release firmware, then the XIP codecs
YP3_XIP = 0xC00000                  # flash as the CPU reads it
# The codec area, start and end: the ELF's __xip_codec_area and
# __xip_codec_area_end. This is for an ELF without the second, from before
# the YP3-T28M's area moved.
YP3_CODECS = (0xE0000, 0x150000)
# What a YP3 package expects of the player's flash: the stock bootloader,
# and the partition table's header and FIRM entry's name and offset, the
# same on the YP3, YP3-S and YP3-A. Not the FIRM length after them, which
# is each model's stock size (YP3 0x192b18, YP3-S 0x174190, YP3-A
# 0x1b9550), nor the FIRM CRC, which isn't stable: 0xdd05 in one YP3's
# 2025 dump, 0xda8e in its 2026 read-back, the rest of the sector the same.
YP3_BOOT = [
    (0x0, 0xD000, "47fe9ad6074d83b8d2a0619bdfb66a021bd94ba4e86abdfaeda574952ed038af"),
    (0xD000, 0x18, "c106fce0e65242ca4575591da7165a53b0c451258008ec453c972af80c6dd486"),
]
# A model whose boot loader isn't YP3_BOOT's: its own pins, written as
# expect.<model>= lines when --boards lists it; rockslop holds a player it
# identifies as that model to these instead (a flasher that doesn't read
# them holds it to YP3_BOOT, and refuses it). The YP3-V's boot loader is
# the others' but for header word 0x1c (0x500) and its CRC16 (yp3-a,
# clean-room facts; rockbox#22's kit); its table header is theirs.
BOOT_OF = {
    "yp3-v": [(0x0, 0xD000, "9cf1022ab7c08a02905d31ff729fe4df8cdab5e2c34be2dae2383d23af05afd9"), YP3_BOOT[1]],
}
BOOT_OF["yp3-b27"] = BOOT_OF["yp3-v"]  # the same boot loader (F-0333)
# The MP230's layout: its boot loader is longer, its table at 0x11000 and FIRM
# at 0x12000 (clean-room facts F-0298..F-0300, F-0343). Its image has other
# load and entry words in FIRM's header, and MANIFEST says layout=.
MP230_TABLE = 0x11000
MP230_FIRM = (0x12000, 0x154000)    # Rockbox, then its codecs
MP230_WORDS = (0x804C40, 0x804C41)  # FIRM + 0x10
MP230_BOOT = [
    (0x60, 0x109F8, "e38602828b673099d2b73046365bf8cdef5399a5c97189ca432efd846ecf5253"),
    (MP230_TABLE, 0x18, "0f6bc7e6dfc302e2a38fbf57c911f82a05295b75f13b0f7085ccbb08e9159d6d"),
]
YP3_FIRM_HEADER = 0x30              # the FIRM header's first word: its size
TS17_SYS = 0x14000                  # fw0_sys: the rescue stub, then Rockbox
TS17_SYS_MAX = 0x1A7000
TS17_STUB = 0x1000                  # the stub's sector
TS17_APP = TS17_SYS + TS17_STUB     # Rockbox, behind the stub
# The rescue stub as the CPU reads it, frozen (v2, 2026-11-14); rockslop
# pins the same hash (src/device/ts17.rs).
TS17_RESCUE_SHA256 = "aa13ea64f60a71227ae55318f91dac94d0f0e7220b6bf73f98b6067367c44f0f"
TS17_RAM0 = (0x01000000, 0x24000)   # Rockbox's initial SP: above the base, up to the top
TS17_APP_BASE = 0x10001000          # TS17_APP as XIP maps it
# package flash goes here; the TS17's stub sector is rockslop's alone
# SL6806 boards: where FIRM starts (the boot loader runs it; below it the
# loader and its table, never written), and TONE, which stays
SL6806_FIRM = {"yp4": 0x10000, "d30": 0x10000, "m7": 0xC000}
SL6806_END = 0x3E0000               # the image's end: the language slot
SL6806_SLOT_END = 0x3F0000          # the slot's own; the model flag is past it
WRITABLE = {"yp3": (0xE000, 0x1FC000), "yp3mp230": (0x12000, 0x1FC000), "ts17": (TS17_APP, 0x1BB000), "ts28": (TS17_APP, 0x1BB000),
            **{t: (f, SL6806_END) for t, f in SL6806_FIRM.items()}}
BOOTFILES = {f".rockbox/rockbox.{t}" for t in WRITABLE}   # Rockbox's BOOTFILE


VOICE = ".rockbox/langs/english.voice"   # what the accessible build speaks from


def die(msg):
    sys.exit(f"mkpkg: {msg}")


def lang_lines(a, target, segs):
    """The MANIFEST's language lines: a build with a language slot says so
    in its card's .rockbox/rockbox-info.txt (`Language IDs: 0x...`,
    `Language slot: OFFSET,SIZE,XIP`); an English-only build has neither."""
    info = Path(a.card or "") / ".rockbox" / "rockbox-info.txt"
    got = {}
    if a.card and info.is_file():
        for line in info.read_text(errors="replace").splitlines():
            k, _, v = line.partition(":")
            if k.strip() in ("Language IDs", "Language slot"):
                got[k.strip()] = v.strip()
    if not got:
        return []
    try:
        ids = num(got["Language IDs"])
        off, size, xip = (num(x) for x in got["Language slot"].split(","))
    except (KeyError, ValueError):
        die(f"{info}: Language IDs and Language slot must both be there, as 0x... and OFFSET,SIZE,XIP ({got})")
    lo, hi = WRITABLE[target]
    if target in SL6806_FIRM:
        hi = SL6806_SLOT_END
    if not 0 <= ids <= 0xFFFFFFFF or size < 64 or off % 4096 or size % 4096 or off < lo or off + size > hi:
        die(f"{info}: language slot {off:#x}+{size:#x} (ids {ids:#x}) is outside {lo:#x}..{hi:#x} or unaligned")
    for o, data in segs:
        if o < off + size and off < o + len(data):
            die(f"the language slot {off:#x}+{size:#x} overlaps the flash image at {o:#x}+{len(data):#x}")
    return [f"lang_ids=0x{ids:08x}", f"lang_slot=0x{off:x},0x{size:x},0x{xip:x}"]


def num(s):
    return int(s, 0)


def sha(b):
    return hashlib.sha256(b).hexdigest()


def elf_symbols(path, names):
    """The values of the ELF32 little-endian file's symbols called `names`."""
    b = Path(path).read_bytes()
    if b[:6] != b"\x7fELF\x01\x01":
        die(f"{path} is not a 32-bit little-endian ELF file")
    got = {}
    try:
        shoff, size, count = *struct.unpack_from("<I", b, 0x20), *struct.unpack_from("<HH", b, 0x2E)
        heads = [struct.unpack_from("<10I", b, shoff + i * size) for i in range(count)]
        for h in heads:
            if h[1] != 2:       # SHT_SYMTAB; h[6] is its string table
                continue
            text = heads[h[6]][4]
            for at in range(h[4], h[4] + h[5], 16):
                name, value = struct.unpack_from("<II", b, at)
                name = b[text + name:b.index(0, text + name)].decode("ascii", "replace")
                if name in names:
                    got[name] = value
    except (struct.error, IndexError, ValueError):
        die(f"{path}: its symbol table can't be read")
    return got


def yp3_codecs(elf):
    """Where the build's codecs go in flash, and where their area ends."""
    names = ("__xip_codec_area", "__xip_codec_area_end")
    got = elf_symbols(elf, names)
    if names[1] not in got:
        if got.get(names[0], YP3_XIP + YP3_CODECS[0]) != YP3_XIP + YP3_CODECS[0]:
            die(f"{elf}: its codec area is at {got[names[0]] - YP3_XIP:#x}, and it doesn't say where that ends ({names[1]})")
        return YP3_CODECS
    if names[0] not in got:
        die(f"{elf} has {names[1]} but no {names[0]}")
    lo, hi = (got[n] - YP3_XIP for n in names)
    if not YP3_FIRM < lo < hi <= WRITABLE["yp3"][1] or lo % 4096 or hi % 4096:
        die(f"{elf}: its codec area {lo:#x}..{hi:#x} can't be one in this flash")
    return lo, hi


def yp3_flash(a):
    placer = Path(a.placer) if a.placer else HERE.parent.parent / "yp3dev" / "package.py"
    if not placer.exists():
        die(f"{placer} not found; pass --placer path/to/yp3dev/package.py")
    if a.base:
        base = Path(a.base).read_bytes()
        if len(base) != YP3_IMAGE:
            die("--base must be a full 2 MiB flash image")
        for off, n, h in YP3_BOOT:
            if sha(base[off:off + n]) != h:
                die(f"--base differs from the YP3 this package expects at {off:#x}+{n:#x}: "
                    "the flasher would refuse that player")
    with tempfile.TemporaryDirectory() as tmp:
        erased, out = Path(tmp) / "erased.bin", Path(tmp) / "image.bin"
        erased.write_bytes(b"\xff" * YP3_IMAGE)
        subprocess.run([sys.executable, str(placer), a.elf, str(erased), str(out)], check=True)
        img = bytearray(out.read_bytes())
    # an older placer kept the base's header, and an erased one has none
    if struct.unpack_from("<I", img, YP3_FIRM)[0] != YP3_FIRM_HEADER:
        die(f"{placer} wrote no FIRM header at {YP3_FIRM:#x}: it predates erased bases")
    codecs, end = yp3_codecs(a.elf)
    for lo, hi in ((0, YP3_FIRM), (end, len(img))):
        if img[lo:hi].strip(b"\xff"):
            die(f"{placer} wrote outside {YP3_FIRM:#x}..{end:#x}, where a release's image goes")
    if a.codecs:
        c = Path(a.codecs).read_bytes()
        if codecs + len(c) > end:
            die(f"codecs.flash does not fit below {end:#x}")
        if img[codecs:end].strip(b"\xff"):
            die(f"Rockbox runs into its codecs' area at {codecs:#x}")
        img[codecs:codecs + len(c)] = c
    region = bytes(img[YP3_FIRM:end]).rstrip(b"\xff")
    region += b"\xff" * (-len(region) % 4096)
    return [(YP3_FIRM, region)], YP3_BOOT


def mp230_flash(a):
    """From the whole flash its build leaves (release.sh PLAYER=yp3mp230:
    flash.bin, erased but for Rockbox and its codecs)."""
    img = Path(a.bin).read_bytes()
    lo, hi = MP230_FIRM
    if len(img) != YP3_IMAGE:
        die("yp3mp230: --bin is the build's whole 2 MiB flash.bin")
    if img[:lo].strip(b"\xff") or img[hi:].strip(b"\xff"):
        die(f"{a.bin} has data outside {lo:#x}..{hi:#x}, where the MP230's image goes")
    if struct.unpack_from("<I", img, lo)[0] != YP3_FIRM_HEADER or struct.unpack_from("<II", img, lo + 0x10) != MP230_WORDS:
        die(f"{a.bin} has no image for the MP230's boot loader at {lo:#x}")
    region = img[lo:hi].rstrip(b"\xff")
    return [(lo, region + b"\xff" * (-len(region) % 4096))], MP230_BOOT


def ts17_flash(a):
    if a.elf:
        tc = os.environ.get("TC", "arm-none-eabi-")
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "rockbox.bin"
            subprocess.run([f"{tc}objcopy", "-O", "binary", a.elf, str(out)], check=True)
            data = out.read_bytes()
    else:
        data = Path(a.bin).read_bytes()
    if data[:4] == b"\x7fELF":
        die(f"{a.bin} is an ELF file: pass it as --elf, or its objcopy -O binary image as --bin")
    if sha(data[:TS17_STUB]) != TS17_RESCUE_SHA256:
        die("the image's first sector is not the frozen rescue stub "
            f"(sha256 {TS17_RESCUE_SHA256[:12]}...): rescue-lark.S must never change")
    app = data[TS17_STUB:]
    if len(app) > TS17_SYS_MAX - TS17_STUB:
        die(f"Rockbox is {len(app)} bytes; fw0_sys holds {TS17_SYS_MAX - TS17_STUB} after the stub")
    sp, reset = struct.unpack_from("<II", app) if len(app) >= 8 else (0, 0)
    if ((sp - TS17_RAM0[0] - 1) & 0xFFFFFFFF >= TS17_RAM0[1] or not reset & 1
            or (reset - TS17_APP_BASE) & 0xFFFFFFFF >= TS17_SYS_MAX - TS17_STUB):
        die(f"the rescue stub would refuse Rockbox's vectors (SP {sp:08x}, reset {reset:08x})")
    return [(TS17_APP, app)], []


def raw_flash(a):
    segs = []
    for f in a.flash or []:
        off, path = f.split(":", 1)
        segs.append((num(off), Path(path).read_bytes()))
    expect = []
    for e in a.expect or []:
        off, n, path = e.split(":", 2)
        off, n = num(off), num(n)
        data = Path(path).read_bytes()
        if len(data) < off + n:
            die(f"--expect {e}: file too short")
        expect.append((off, n, sha(data[off:off + n])))
    return segs, expect


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("kind", choices=("yp3", "yp3mp230", "ts17", "ts28", "yp4", "m7", "d30", "raw"))
    p.add_argument("-o", "--out", required=True)
    p.add_argument("--version", required=True)
    p.add_argument("--title", default="")
    p.add_argument("--card", help="directory whose contents go on the SD card (holds .rockbox)")
    p.add_argument("--fast", action="store_true")
    p.add_argument("--elf")
    p.add_argument("--bin")
    p.add_argument("--base", help="yp3: a 2 MiB flash image, checked against YP3_BOOT")
    p.add_argument("--codecs")
    p.add_argument("--placer")
    p.add_argument("--target", choices=tuple(t for t in WRITABLE if t != "yp3mp230"))
    p.add_argument("--flavour", choices=("accessible",),
                   help="the YP3 family's build that speaks: name the release asset "
                        "rockbox-yp3access-<tag>.tar.xz. Every other build has no flavour")
    p.add_argument("--reset", metavar="SETTINGS",
                   help="config.cfg settings to drop when the card had another build (comma-separated, "
                        "e.g. 'wps,sbs,ui viewport'): those of themes this one can't load")
    p.add_argument("--usb-reload", action="store_true",
                   help="the build loads its settings again when a USB session ends "
                        "(HAVE_USB_SETTINGS_RELOAD): a --reset needs no restart")
    p.add_argument("--boards", help="the player models it runs on, comma-separated (yp3,yp3-s,yp3-a); "
                   "without it, rockslop takes the target's first board alone")
    p.add_argument("--flash", action="append", help="OFFSET:FILE")
    p.add_argument("--expect", action="append", help="OFFSET:SIZE:FILE (hash that range of FILE)")
    a = p.parse_args()

    if a.kind == "yp3":
        if not a.elf:
            die("yp3 needs --elf")
        target, (segs, expect) = "yp3", yp3_flash(a)
    elif a.kind == "yp3mp230":
        if not a.bin or a.elf or a.boards or a.flavour:
            die("yp3mp230 needs --bin, the build's flash.bin (and is for the MP230 alone: no --boards)")
        a.boards = "yp3-mp230"
        target, (segs, expect) = a.kind, mp230_flash(a)
    elif a.kind in ("ts17", "ts28"):
        if bool(a.elf) == bool(a.bin):
            die(f"{a.kind} needs one of --elf or --bin")
        target, (segs, expect) = a.kind, ts17_flash(a)
    elif a.kind in SL6806_FIRM:
        if not a.bin or a.elf:
            die(f"{a.kind} needs --bin (a flat image for FIRM)")
        target, segs, expect = a.kind, [(SL6806_FIRM[a.kind], Path(a.bin).read_bytes())], []
    else:
        if not a.target or not a.flash:
            die("raw needs --target and at least one --flash")
        target, (segs, expect) = a.target, raw_flash(a)

    lo, hi = WRITABLE[target]
    for off, data in segs:
        if off < lo or off + len(data) > hi or off % 4096:
            die(f"flash image at {off:#x}+{len(data):#x} is outside {lo:#x}..{hi:#x} or unaligned")

    card = []
    if a.card:
        root = Path(a.card)
        if not (root / ".rockbox").is_dir():
            die(f"{root} has no .rockbox directory")
        for dirpath, dirnames, filenames in os.walk(root):
            dirnames.sort()
            for n in sorted(dirnames + filenames):
                full = Path(dirpath) / n
                if full.is_symlink():
                    die(f"{full}: symlinks are not allowed in the card tree")
                rel = full.relative_to(root).as_posix()
                if rel in BOOTFILES:
                    # the firmware goes to flash; a copy on the card makes
                    # Rockbox offer to reboot into it from there (ROLO),
                    # which fails on these players
                    print(f"mkpkg: leaving out {rel}: the firmware is in flash", file=sys.stderr)
                    continue
                card.append((rel, full))
        card.sort(key=lambda x: x[0])

    lang = lang_lines(a, target, segs)

    epoch = int(os.environ.get("SOURCE_DATE_EPOCH", datetime.datetime.now(datetime.timezone.utc).timestamp()))
    built = datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc).strftime("%Y-%m-%d")
    mp230 = target == "yp3mp230"
    # (the MP230's names its family, as the YP3-T28M's: the asset's name says
    # which build)
    manifest = [f"format={FORMAT_LAYOUT if mp230 else FORMAT}", f"target={'yp3' if mp230 else target}", f"version={a.version}", f"built={built}"]
    if mp230:
        manifest.append(f"layout={MP230_TABLE:#x}")
    if a.title:
        manifest.append(f"title={a.title}")
    boards = []
    if a.boards:
        boards = [b.strip() for b in a.boards.split(",") if b.strip()]
        if not boards or any(b not in BOARDS.get(target, ()) for b in boards):
            sys.exit(f"--boards {a.boards}: {target} boards are {', '.join(BOARDS.get(target, ()))}")
        manifest.append("boards=" + ",".join(boards))
    if a.flavour == "accessible":
        if target != "yp3":
            die("--flavour accessible is the YP3 family's")
        if VOICE not in (rel for rel, _ in card):
            die(f"--flavour accessible needs {VOICE} in the card tree: without it the player is silent")
    if a.flavour:
        manifest.append(f"flavour={a.flavour}")
    if a.reset:
        keys = [k.strip() for k in a.reset.split(",") if k.strip()]
        bad = [k for k in keys if any(c in k for c in ":=#\n")]
        if not keys or bad:
            sys.exit(f"--reset: config.cfg setting names, comma-separated (not {', '.join(bad) or 'empty'})")
        manifest.append("reset=" + ",".join(keys))
    if a.usb_reload:
        manifest.append("usb-reload=yes")
    manifest += lang
    manifest += [f"expect=0x{off:x} 0x{n:x} {h}" for off, n, h in expect]
    for b in boards:
        manifest += [f"expect.{b}=0x{off:x} 0x{n:x} {h}" for off, n, h in BOOT_OF.get(b, [])]
    sums = [f"{sha(data)}  flash/0x{off:08x}.bin" for off, data in segs]
    for rel, full in card:
        if full.is_file():
            h = hashlib.sha256()
            with open(full, "rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            sums.append(f"{h.hexdigest()}  card/{rel}")

    def info(name, size, d=False):
        t = tarfile.TarInfo(name)
        t.size = size
        t.mtime = epoch
        t.mode = 0o755 if d else 0o644
        t.type = tarfile.DIRTYPE if d else tarfile.REGTYPE
        t.uid = t.gid = 0
        t.uname = t.gname = ""
        return t

    def add_bytes(tar, name, data):
        tar.addfile(info(name, len(data)), io.BytesIO(data))

    preset = 6 if a.fast else 9 | lzma.PRESET_EXTREME
    out = Path(a.out)
    tmp = out.with_name(out.name + ".part")
    with tarfile.open(tmp, "w:xz", preset=preset, format=tarfile.PAX_FORMAT) as tar:
        add_bytes(tar, "MANIFEST", ("\n".join(manifest) + "\n").encode())
        add_bytes(tar, "SHA256SUMS", ("\n".join(sums) + "\n").encode())
        tar.addfile(info("flash", 0, d=True))
        for off, data in segs:
            add_bytes(tar, f"flash/0x{off:08x}.bin", data)
        if card:
            tar.addfile(info("card", 0, d=True))
        for rel, full in card:
            if full.is_dir():
                tar.addfile(info(f"card/{rel}", 0, d=True))
            else:
                with open(full, "rb") as f:
                    tar.addfile(info(f"card/{rel}", full.stat().st_size), f)
    tmp.replace(out)
    nfiles = sum(1 for _, f in card if f.is_file())
    print(f"{out}: {target} {a.version}, flash {sum(len(d) for _, d in segs)} bytes in {len(segs)} image(s), "
          f"card {nfiles} files, {out.stat().st_size} bytes")


if __name__ == "__main__":
    main()
