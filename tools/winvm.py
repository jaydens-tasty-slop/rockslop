#!/usr/bin/env python3
"""Drives a throwaway copy of the Windows test VM, for trying rockslop there.

    winvm.py start [--network]     a new overlay over the real disk, no window
    winvm.py ssh 'POWERSHELL'      run a command (session 0: no desktop)
    winvm.py desk 'COMMAND LINE'   run a program on the logged-in desktop
    winvm.py put FILE... DIR | get PATH DIR      (Windows paths as C:/rs)
    winvm.py shot OUT.png
    winvm.py key ret | key ctrl-a | type 'text' | click X Y   (X Y in screenshot pixels)
    winvm.py attach BUS-PORT VID:PID SERIAL   (SERIAL - : it must have none)
    winvm.py detach [--restart]    (--restart: rockslop or rockslop-cli runs in
                                   the VM and, by its log, waits for the
                                   player's restart)
    winvm.py fake SOCKET | unfake  a made-up player (tools/fakeusb.py)
    winvm.py status
    winvm.py stop [--discard]      clean shutdown; --discard deletes the overlay

The user's Windows (~/vms/win11/WIN11.cow) is never written: it's the read-only
file behind the overlay, and the UEFI variables and TPM state are copies.
Never start the original while an overlay exists: that would spoil the overlay.
Everything of ours is in build/winvm of the rockbox-yp3 tree. No share: files
go over SSH.
"""
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import time

VM = os.path.expanduser("~/vms/win11")
# build/winvm beside the checkout (a worktree uses its main checkout's)
REPO = subprocess.run(["git", "-C", os.path.dirname(os.path.abspath(__file__)), "rev-parse",
                       "--path-format=absolute", "--git-common-dir"],
                      check=True, capture_output=True, text=True).stdout.strip()
DIR = os.environ.get("WINVM_DIR") or os.path.normpath(f"{REPO}/../../build/winvm")
USER = os.environ.get("WINVM_USER") or os.environ["USER"]  # in Windows
DISK = f"{VM}/WIN11.cow"
OVERLAY = f"{DIR}/overlay.qcow2"
VARS = f"{DIR}/vars.fd"
TPM = f"{DIR}/tpm"
QMP = f"{DIR}/qmp.sock"
TPM_SOCK = f"{DIR}/tpm.sock"
PIDS = f"{DIR}/pids.json"
BASE = f"{DIR}/base.json"
SSH_PORT = "2223"
SSH_OPTS = ["-i", f"{VM}/ssh/id_ed25519", "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes",
            "-o", "ConnectTimeout=5", "-o", "StrictHostKeyChecking=accept-new",
            "-o", f"UserKnownHostsFile={DIR}/known_hosts", "-o", "LogLevel=ERROR"]
MIN_FREE = 40 << 30


def die(msg):
    sys.exit(f"winvm: {msg}")


def qmp(*commands):
    """Runs (name, arguments) pairs over QMP and returns the last answer."""
    try:
        return qmp_run(commands)
    except (OSError, ValueError) as e:
        die(f"the VM went away ({e})")


def qmp_run(commands):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(30)
        try:
            s.connect(QMP)
        except OSError as e:
            die(f"the VM isn't running ({e})")
        f = s.makefile("rw")
        f.readline()
        answer = None
        for name, args in (("qmp_capabilities", {}),) + commands:
            f.write(json.dumps({"execute": name, "arguments": args}) + "\n")
            f.flush()
            while True:
                line = f.readline()
                if not line:
                    die(f"{name}: the VM went away")
                r = json.loads(line)
                if "error" in r:
                    die(f"{name}: {r['error']['desc']}")
                if "return" in r:
                    answer = r["return"]
                    break
        return answer


def ssh(command, **kw):
    return subprocess.run(["ssh", *SSH_OPTS, "-p", SSH_PORT, f"{USER}@127.0.0.1", command], **kw)


def alive(pid):
    """Whether pid runs and is ours (a pid can be used again by something else)."""
    try:
        with open(f"/proc/{pid}/cmdline") as f:
            return DIR in f.read()
    except OSError:
        return False


def pids():
    try:
        with open(PIDS) as f:
            return {k: p for k, p in json.load(f).items() if alive(p)}
    except OSError:
        return {}


def base_state():
    st = os.stat(DISK)
    return [st.st_size, st.st_mtime_ns]


def free():
    return shutil.disk_usage(DIR).free


def start(args):
    if pids():
        die(f"already running: {pids()}")
    os.makedirs(DIR, exist_ok=True)
    if free() < MIN_FREE:
        die("less than 40 GB free on the disk")
    for s in (QMP, TPM_SOCK):
        if os.path.exists(s):
            os.unlink(s)
    if os.path.exists(OVERLAY):
        with open(BASE) as f:
            if json.load(f) != base_state():
                die("the real disk changed since this overlay was made: stop --discard first")
    else:
        # Fails while the original runs: QEMU holds its write lock.
        subprocess.run(["qemu-img", "info", DISK], check=True, stdout=subprocess.DEVNULL)
        shutil.copyfile(f"{VM}/secboot/OVMF_VARS.secboot.fd", VARS)
        os.makedirs(TPM, exist_ok=True)
        shutil.copyfile(f"{VM}/tpm/tpm2-00.permall", f"{TPM}/tpm2-00.permall")
        with open(BASE, "w") as f:
            json.dump(base_state(), f)
        subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-F", "qcow2",
                        "-b", DISK, OVERLAY], check=True)
    log = open(f"{DIR}/vm.log", "a")
    spawn = dict(stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    run = {}

    def go(name, cmd):
        child = subprocess.Popen(cmd, **spawn)
        run[name] = child.pid
        with open(PIDS, "w") as f:
            json.dump(run, f)
        return child

    go("swtpm", ["swtpm", "socket", "--tpm2", "--tpmstate", f"dir={TPM}",
                 "--ctrl", f"type=unixio,path={TPM_SOCK}", "--terminate"])
    for _ in range(100):
        if os.path.exists(TPM_SOCK):
            break
        time.sleep(0.1)
    else:
        die(f"no TPM, see {DIR}/vm.log")
    restrict = "" if "--network" in args else "restrict=on,"
    memory = os.environ.get("VM_MEMORY", "5G")
    vm = go("qemu", [
        "nice", "-n", "5", "qemu-system-x86_64",
        "-name", "winvm-rockslop", "-enable-kvm", "-machine", "q35,smm=on",
        "-cpu", "host,hv_relaxed,hv_vapic,hv_spinlocks=0x1fff,hv_time",
        "-m", memory, "-smp", "cores=4", "-rtc", "base=localtime,clock=host",
        "-boot", "order=c",
        "-display", "none", "-qmp", f"unix:{QMP},server=on,wait=off",
        "-device", "qemu-xhci,id=xhci", "-device", "usb-tablet",
        "-device", "virtio-serial-pci,id=virtio-serial0",
        "-drive", f"if=pflash,format=raw,readonly=on,file={VM}/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd",
        "-drive", f"if=pflash,format=raw,file={VARS}",
        "-drive", f"file={OVERLAY},if=virtio,format=qcow2",
        "-chardev", f"socket,id=chrtpm,path={TPM_SOCK}",
        "-tpmdev", "emulator,id=tpm0,chardev=chrtpm", "-device", "tpm-tis,tpmdev=tpm0",
        "-device", "virtio-vga",
        "-nic", f"user,model=virtio-net-pci,{restrict}hostfwd=tcp:127.0.0.1:{SSH_PORT}-:22",
    ])
    end = time.time() + 300
    while time.time() < end:
        if vm.poll() is not None:
            die(f"QEMU ended, see {DIR}/vm.log")
        if ssh("echo up", capture_output=True).returncode == 0:
            print("up")
            return
        time.sleep(3)
    die("no SSH after 5 minutes (the VM is still running)")


def desk(command):
    """A scheduled task with the interactive token is the way onto the desktop."""
    exe, _, rest = command.partition(" ")
    q = lambda s: "'" + s.replace("'", "''") + "'"
    ps = f"$a = New-ScheduledTaskAction -Execute {q(exe)}"
    if rest:
        ps += f" -Argument {q(rest)}"
    # (one left from before may still count as running, and then the next waits)
    ps = ("Get-ScheduledTask winvm -ErrorAction SilentlyContinue | ForEach-Object "
          "{ Stop-ScheduledTask winvm; Unregister-ScheduledTask winvm -Confirm:$false }; ") + ps
    ps += ("; $p = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive"
           "; Register-ScheduledTask -Force -TaskName winvm -Action $a -Principal $p | Out-Null"
           "; Start-ScheduledTask -TaskName winvm")
    sys.exit(ssh(ps).returncode)


KEYS = {" ": "spc", "\n": "ret", "\t": "tab", "-": "minus", "=": "equal", ".": "dot", ",": "comma",
        "/": "slash", "\\": "backslash", ";": "semicolon", "'": "apostrophe"}
SHIFTED = {"_": "minus", ":": "semicolon", '"': "apostrophe", "+": "equal", "?": "slash",
           "!": "1", "(": "9", ")": "0", "&": "7", "*": "8"}


def key(combo):
    qmp(("send-key", {"keys": [{"type": "qcode", "data": k} for k in combo.split("-")],
                      "hold-time": 60}))
    time.sleep(0.12)


def type_text(text):
    for c in text:
        if c in SHIFTED or c.isupper():
            key("shift-" + SHIFTED.get(c, c.lower()))
        elif c.isalnum() or c in KEYS:
            key(KEYS.get(c, c))
        else:
            die(f"no key for {c!r}")


def shot(out):
    qmp(("screendump", {"filename": os.path.abspath(out), "format": "png"}))


def click(x, y):
    probe = f"{DIR}/probe.png"
    shot(probe)
    with open(probe, "rb") as f:
        head = f.read(24)
    w, h = int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")
    at = [{"type": "abs", "data": {"axis": a, "value": int((v + 0.5) * 32767 / n)}}
          for a, v, n in (("x", x, w), ("y", y, h))]
    qmp(("input-send-event", {"events": at}))
    for down in (True, False):
        time.sleep(0.1)
        qmp(("input-send-event",
             {"events": [{"type": "btn", "data": {"button": "left", "down": down}}]}))


def busy():
    """rockslop may be writing flash: then the player and the VM stay."""
    r = ssh("(Get-Process rockslop* -ErrorAction SilentlyContinue).Name", capture_output=True, text=True)
    if r.returncode not in (0, 1) or r.stdout.strip():
        die(f"rockslop runs in the VM (or it can't be asked): {r.stdout.strip() or r.stderr.strip()}")


def attached():
    return any(d["name"] == "player" for d in qmp(("qom-list", {"path": "/machine/peripheral"})))


def attach(port, ident, serial):
    """QEMU follows the socket through every replug, so check who is in it."""
    def sysfs(name):
        try:
            with open(f"/sys/bus/usb/devices/{port}/{name}") as f:
                return f.read().strip()
        except FileNotFoundError:
            return "-"
    found = f"{sysfs('idVendor')}:{sysfs('idProduct')}", sysfs("serial")
    if found != (ident, serial):
        die(f"port {port} holds {' '.join(found)}, not {ident} {serial}")
    bus, _, path = port.partition("-")
    qmp(("device_add", {"driver": "usb-host", "bus": "xhci.0", "id": "player",
                        "hostbus": int(bus), "hostport": path}))


WAITS = "waiting for Rockbox's USB disk"


def waits(log):
    """Whether the last job in rockslop.log waits for the player's restart:
    that is the last thing it said, but for its words on the missing disk."""
    missing = "no Rockbox disk", "no USB disk from Rockbox yet"
    said = [x for x in log.splitlines() if x.strip() and not any(m in x for m in missing)]
    return bool(said) and said[-1].endswith(WAITS)


def detach(how=None):
    if how == "--restart":
        r = ssh(r"Get-Content -Tail 40 $env:APPDATA\rockslop\rockslop.log", capture_output=True, text=True)
        if r.returncode or not waits(r.stdout):
            die("rockslop doesn't wait for a restart: the player stays")
    elif how:
        die(f"detach {how}?")
    else:
        busy()
    qmp(("device_del", {"id": "player"}))


def fake(path):
    qmp(("chardev-add", {"id": "fake", "backend": {"type": "socket", "data": {
            "addr": {"type": "unix", "data": {"path": os.path.abspath(path)}}, "server": False}}}),
        ("device_add", {"driver": "usb-redir", "bus": "xhci.0", "id": "fakeusb", "chardev": "fake"}))


def unfake():
    qmp(("device_del", {"id": "fakeusb"}))  # takes its chardev along


def stop(args):
    run = pids()
    if "qemu" in run:
        busy()
        ssh("shutdown /s /t 0")
        end = time.time() + 180
        while "qemu" in pids():
            if time.time() > end:
                die("Windows didn't shut down in 3 minutes; still running")
            time.sleep(1)
    if "swtpm" in pids():
        os.kill(run["swtpm"], signal.SIGTERM)
    if "--discard" in args:
        for f in (OVERLAY, VARS, f"{TPM}/tpm2-00.permall", BASE):
            if os.path.exists(f):
                os.unlink(f)
    print("stopped")


def status():
    run = pids()
    print("running:", run or "nothing")
    if os.path.exists(OVERLAY):
        print(f"overlay: {os.stat(OVERLAY).st_blocks * 512 / 2**30:.1f} GB")
        with open(BASE) as f:
            print("real disk:", "unchanged" if json.load(f) == base_state() else "CHANGED")
    print(f"disk free: {free() / 2**30:.0f} GB")
    if "qemu" in run:
        print("player attached:", attached())


def main(argv):
    if not argv:
        sys.exit(__doc__)
    cmd, args = argv[0], argv[1:]
    if cmd == "start":
        start(args)
    elif cmd == "ssh":
        sys.exit(ssh(args[0]).returncode)
    elif cmd == "desk":
        desk(args[0])
    elif cmd == "put":
        sys.exit(subprocess.run(["scp", *SSH_OPTS, "-r", "-P", SSH_PORT, *args[:-1],
                                 f"{USER}@127.0.0.1:{args[-1]}"]).returncode)
    elif cmd == "get":
        sys.exit(subprocess.run(["scp", *SSH_OPTS, "-r", "-P", SSH_PORT,
                                 f"{USER}@127.0.0.1:{args[0]}", args[1]]).returncode)
    elif cmd == "shot":
        shot(args[0])
    elif cmd == "key":
        key(args[0])
    elif cmd == "type":
        type_text(args[0])
    elif cmd == "click":
        click(int(args[0]), int(args[1]))
    elif cmd == "attach":
        attach(*args)
    elif cmd == "detach":
        detach(*args)
    elif cmd == "fake":
        fake(args[0])
    elif cmd == "unfake":
        unfake()
    elif cmd == "status":
        status()
    elif cmd == "stop":
        stop(args)
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
