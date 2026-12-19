#!/usr/bin/env python3
"""Start a system in QEMU (UEFI) from a small ISO that tetron-netboot makes, and watch it on a serial port that sits on a PCI card, as the one of
Intel AMT does. Nothing is installed, there is no disk unless --disk is given.

usage: qemu.py --iso FULL.iso --log DIR [--profile P] [--tty ttyS4] [--mem 2048] [--limit 240] [--disk FILE] [--net NET] [--netboot-arg X]... STEP...
--net: the built-in network of QEMU stalled three times in a download of 4 GB. For such a test make a real interface first:
         sudo ip tuntap add nbtest0 mode tap user $USER; sudo ip link set nbtest0 master virbr0 up
         ... --net tap,ifname=nbtest0,script=no,downscript=no --netboot-arg=--bind --netboot-arg=192.168.122.1
         sudo ip link del nbtest0
STEP:  REGEX      wait until the console shows it
       =TEXT      type TEXT and Enter
       !COMMAND   run it in the shell of the started system; it must end with 0. The prompt must end with "$ " or "# "
       @eject     pull the virtual CD out
Needs: python3-pexpect, qemu-system-x86, ovmf. The program must be built: cargo build --release"""
import argparse, ctypes, json, os, re, shutil, socket, subprocess, sys, time
import pexpect
ap = argparse.ArgumentParser(usage=__doc__)
ap.add_argument("--iso", required=True); ap.add_argument("--log", required=True); ap.add_argument("--profile", default="tetronos-live")
ap.add_argument("--tty", default="ttyS4"); ap.add_argument("--mem", default="2048"); ap.add_argument("--limit", type=int, default=240)
ap.add_argument("--disk"); ap.add_argument("--net", default="user"); ap.add_argument("--port", default="8932"); ap.add_argument("--netboot-arg", action="append", default=[]); ap.add_argument("steps", nargs="+")
a = ap.parse_args(); root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.makedirs(a.log, exist_ok=True); d = os.path.abspath(a.log); t0 = time.time(); n = 0; vm = None
def say(*x): print(f"{time.time()-t0:6.1f} s ", *x, flush=True)
clean = lambda s: re.sub(r"\x1b\[[0-9;?]*[a-zA-Z]|\x1b[()][A-Z0-9]|\r", "", s)
# A test that is killed must not leave a server or a machine behind: the kernel ends them together with us (PR_SET_PDEATHSIG).
def with_us(): ctypes.CDLL(None).prctl(1, 15)
# ----- the program under test
nb = open(f"{d}/netboot.log", "w+")
run = subprocess.Popen([f"{root}/target/release/tetron-netboot", "run", "--iso", a.iso, "--out", f"{d}/small.iso", "--profile", a.profile, "--tty", a.tty,
                        "--port", a.port, *a.netboot_arg], stdout=nb, stderr=nb, preexec_fn=with_us)
try:
    while "serving." not in open(nb.name).read():
        if run.poll() is not None: say("FAIL tetron-netboot:", open(nb.name).read()); sys.exit(1)
        time.sleep(0.2)
    say(f"small ISO: {os.path.getsize(d + '/small.iso')//1000000} MB")
    # ----- the machine
    shutil.copy("/usr/share/OVMF/OVMF_VARS_4M.fd", f"{d}/vars.fd")
    disk = ["-drive", f"if=none,id=hd,format=raw,file={a.disk}", "-device", "nvme,drive=hd,serial=QEMUDISK1"] if a.disk else []
    vm = pexpect.spawn("qemu-system-x86_64", ["-nodefaults", "-enable-kvm", "-cpu", "host", "-smp", "4", "-m", a.mem, "-display", "none", "-monitor", "none",
        "-drive", "if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd", "-drive", f"if=pflash,format=raw,file={d}/vars.fd",
        "-serial", "none", "-chardev", "stdio,id=c", "-device", "pci-serial,chardev=c", "-qmp", f"unix:{d}/qmp.sock,server,nowait",
        "-device", "qemu-xhci", "-drive", f"if=none,id=d,format=raw,readonly=on,media=cdrom,file={d}/small.iso", "-device", "usb-storage,drive=d,id=cd,bootindex=1",
        "-nic", f"{a.net},model=virtio-net-pci", *disk], encoding="utf-8", codec_errors="replace", dimensions=(50, 200), preexec_fn=with_us)
    vm.logfile_read = open(f"{d}/console.log", "w")
    end = time.time() + a.limit
    def wait(p): vm.expect(p, timeout=max(1, end - time.time()))
    for s in a.steps:
        if s == "@eject":
            q = socket.socket(socket.AF_UNIX); q.connect(f"{d}/qmp.sock"); f = q.makefile("rw"); f.readline()
            for c in ({"execute": "qmp_capabilities"}, {"execute": "device_del", "arguments": {"id": "cd"}}): f.write(json.dumps(c) + "\n"); f.flush(); f.readline()
            q.close(); time.sleep(2); say("CD pulled out")
        elif s.startswith("="): vm.sendline(s[1:]); say("typed", s[1:])
        elif s.startswith("!"):
            n += 1; vm.sendline(f"{s[1:]}; echo T{n}_$?"); wait(rf"T{n}_(\d+)\r"); rc = vm.match.group(1); out = clean(vm.before).strip().split("\n")[1:]
            say("PASS" if rc == "0" else "FAIL", s[1:], *(["|", " / ".join(out)[-300:]] if out else []))
            if rc != "0": sys.exit(1)
            wait(r"[$#] ")
        else: wait(s); say("PASS saw", s)
    say("ALL PASS")
except (pexpect.TIMEOUT, pexpect.EOF) as e:
    say("FAIL", type(e).__name__, "last text:", clean(vm.before if isinstance(vm.before, str) else "")[-1500:]); sys.exit(1)
finally:
    if vm: vm.close(force=True)
    run.terminate(); run.wait(); print(open(nb.name).read())
    for f in ("small.iso", "vars.fd", "qmp.sock"):   # big or useless afterwards, the logs stay
        if os.path.exists(f"{d}/{f}"): os.remove(f"{d}/{f}")
