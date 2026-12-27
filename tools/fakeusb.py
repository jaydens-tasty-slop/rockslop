#!/usr/bin/env python3
"""A made-up USB disk for the test VM: an Actions player in its own firmware.

    fakeusb.py SOCKET DISK.img      then: winvm.py fake SOCKET

Speaks usbredir over a Unix socket to QEMU's usb-redir device, so no player
and no root are needed. It answers the SCSI commands Windows sends a USB disk
and Actions' identity (0xcc); it only notes the restart into download mode
(0xcb) and anything else it doesn't know. The disk is a copy in memory.
"""
import os
import socket
import struct
import sys

VID, PID, SERIAL = 0x10D6, 0xB00B, "MADEUP0001"
HELLO, CONNECT, RESET, INTERFACES, ENDPOINTS = 0, 1, 3, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS, CANCEL = 6, 7, 8, 9, 10, 11, 21
CONTROL, BULK = 100, 101
STALL = 4
# the device's version, the endpoints' packet sizes, 64-bit ids, 32-bit bulk
# lengths (QEMU's xHCI wants the last three)
CAPS = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6

DEVICE = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0, 0, 0, 64, VID, PID, 0x100, 1, 2, 3, 1)
CONFIG = (struct.pack("<BBHBBBBB", 9, 2, 32, 1, 1, 0, 0x80, 250) + bytes([9, 4, 0, 0, 2, 8, 6, 0x50, 0])
          + struct.pack("<BBBBHB", 7, 5, 0x81, 2, 512, 0) + struct.pack("<BBBBHB", 7, 5, 0x02, 2, 512, 0))
QUALIFIER = struct.pack("<BBHBBBBBB", 10, 6, 0x200, 0, 0, 0, 64, 1, 0)
STRINGS = {1: "Actions", 2: "HS USB FlashDisk", 3: SERIAL}


def say(*a):
    print(*a, flush=True)


class Player:
    def __init__(self, conn, disk):
        self.conn, self.disk = conn, disk
        self.config = 0
        self.waiting = []  # bulk reads with nothing to give them yet
        self.out = []      # what the next bulk reads get
        self.cbw = None    # the write under way: tag, block, bytes to come
        self.sense = 0

    def send(self, kind, ident, body=b""):
        self.conn.sendall(struct.pack("<IIQ", kind, len(body), ident) + body)

    def send_bulk(self, ident, ep, status, length, stream, data=b""):
        self.send(BULK, ident, struct.pack("<BBHIH", ep, status, length & 0xFFFF, stream, length >> 16) + data)

    def plug_in(self):
        kinds, sizes = [255] * 32, [0] * 32
        for at, kind, size in ((0, 0, 64), (16, 0, 64), (17, 2, 512), (2, 2, 512)):
            kinds[at], sizes[at] = kind, size
        self.send(ENDPOINTS, 0, bytes(kinds) + bytes(64) + struct.pack("<32H", *sizes))
        one = lambda v: bytes([v]) + bytes(31)
        self.send(INTERFACES, 0, struct.pack("<I", 1) + one(0) + one(8) + one(6) + one(0x50))
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 2, 0, 0, 0, VID, PID, 0x100))

    def control(self, ident, body):
        ep, req, kind, _, value, index, length = struct.unpack_from("<BBBBHHH", body)
        data, status = b"", 0
        if (kind, req) == (0x80, 6):
            what, n = value >> 8, value & 0xFF
            if what == 3 and (n == 0 or n in STRINGS):
                s = b"\x09\x04" if n == 0 else STRINGS[n].encode("utf-16-le")
                data = bytes([len(s) + 2, 3]) + s
            else:
                data = {1: DEVICE, 2: CONFIG, 6: QUALIFIER}.get(what)
        elif (kind, req) == (0xA1, 0xFE):
            data = b"\0"
        elif (kind, req) == (0x80, 0):
            data = b"\0\0"
        elif (kind, req) == (0x21, 0xFF):
            self.out, self.cbw = [], None
        elif (kind, req) != (0x02, 1):
            data = None
        if data is None:
            data, status = b"", STALL
        data = data[:length] if kind & 0x80 else b""
        n = len(data) if kind & 0x80 else length
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, kind, status, value, index, n) + data)

    def bulk(self, ident, body):
        ep, _, low, stream, high = struct.unpack_from("<BBHIH", body)
        length = high << 16 | low
        if ep & 0x80:
            self.waiting.append((ident, ep, length, stream))
        else:
            self.took(body[10:])
            self.send_bulk(ident, ep, 0, length, stream)
        while self.waiting and self.out:
            ident, ep, length, stream = self.waiting.pop(0)
            chunk, rest = self.out[0][:length], self.out[0][length:]
            self.out[:1] = [rest] if rest else []
            self.send_bulk(ident, ep, 0, len(chunk), stream, chunk)

    def status(self, tag, left=0, bad=0):
        self.out.append(struct.pack("<4sIIB", b"USBS", tag, left, bad))

    def took(self, data):
        if self.cbw:
            tag, at, left = self.cbw
            self.disk[at:at + len(data)] = data
            self.cbw = (tag, at + len(data), left - len(data))
            if self.cbw[2] <= 0:
                self.cbw = None
                self.status(tag)
            return
        if len(data) != 31 or data[:4] != b"USBC":
            return say("not a command:", data[:31].hex())
        tag, want, flags, _, n = struct.unpack_from("<IIBBB", data, 4)
        c = data[15:15 + n]
        blocks = len(self.disk) // 512
        reply, bad = b"", 0
        if c[0] == 0x12 and not c[1] & 1:
            reply = b"\x00\x80\x02\x02\x1f\0\0\0" + b"ACTIONS HS USB FlashDisk1.00"
        elif c[0] == 0x25:
            reply = struct.pack(">II", blocks - 1, 512)
        elif c[0] == 0x23:
            reply = struct.pack(">III", 8, blocks, 2 << 24 | 512)
        elif c[0] == 0x03:
            reply = bytes([0x70, 0, self.sense, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x20 if self.sense else 0, 0, 0, 0, 0, 0])
            self.sense = 0
        elif c[0] == 0x1A:
            reply = b"\x03\0\0\0"
        elif c[0] == 0x5A:
            reply = b"\0\x06\0\0\0\0\0\0"
        elif c[0] == 0x28:
            at, count = struct.unpack_from(">I", c, 2)[0], struct.unpack_from(">H", c, 7)[0]
            reply = bytes(self.disk[at * 512:(at + count) * 512])
        elif c[0] == 0x2A:
            self.cbw = (tag, struct.unpack_from(">I", c, 2)[0] * 512, want)
            return
        elif c[0] == 0xCC:
            reply = b"ACTIONSUSBD"
            say("identity asked (0xcc)")
        elif c[0] not in (0x00, 0x1B, 0x1E, 0x2F, 0x35):
            say("RESTART INTO DOWNLOAD MODE ASKED (0xcb)" if c[0] == 0xCB else f"unknown command {c.hex()}")
            bad, self.sense = 1, 5
        reply = reply[:want]
        if want and flags & 0x80:
            self.out.append(reply)  # empty: a zero-length packet
        elif want:
            say(f"data for a command that takes none: {c.hex()}")
        self.status(tag, want - len(reply), bad)

    def run(self):
        f = self.conn.makefile("rb")
        # the hellos have 32-bit ids, everything after them 64-bit ones
        hello = b"fakeusb".ljust(64, b"\0") + struct.pack("<I", CAPS)
        self.conn.sendall(struct.pack("<III", HELLO, len(hello), 0) + hello)
        f.read(struct.unpack("<III", f.read(12))[1])
        self.plug_in()
        while head := f.read(16):
            kind, size, ident = struct.unpack("<IIQ", head)
            body = f.read(size)
            if kind == CONTROL:
                self.control(ident, body)
            elif kind == BULK:
                self.bulk(ident, body)
            elif kind in (SET_CONFIG, GET_CONFIG):
                self.config = body[0] if kind == SET_CONFIG else self.config
                self.send(CONFIG_STATUS, ident, bytes([0, self.config]))
            elif kind in (SET_ALT, GET_ALT):
                self.send(ALT_STATUS, ident, bytes([0, body[0], 0]))
            elif kind == CANCEL:
                gone = [w for w in self.waiting if w[0] == ident]
                self.waiting = [w for w in self.waiting if w[0] != ident]
                for i, ep, _, stream in gone:
                    self.send_bulk(i, ep, 1, 0, stream)
            elif kind == RESET:
                self.waiting, self.out, self.cbw = [], [], None


def main():
    path, image = sys.argv[1:]
    with open(image, "rb") as f:
        disk = bytearray(f.read())
    if os.path.exists(path):
        os.unlink(path)
    with socket.socket(socket.AF_UNIX) as s:
        s.bind(path)
        os.chmod(path, 0o600)
        s.listen(1)
        while True:
            conn, _ = s.accept()
            say("connected")
            try:
                Player(conn, disk).run()
            except OSError as e:
                say(f"gone: {e}")
            say("disconnected")


main()
