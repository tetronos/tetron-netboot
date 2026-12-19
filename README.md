# tetron-netboot

Makes a small boot ISO from a big one, and serves the rest over HTTP.

Starting a machine from a virtual CD over Intel AMT or a BMC is slow: 500 MB take 20 minutes or more, and some programs can not serve images over 2 GiB at all. With this program the virtual CD holds only the boot loader, the kernel and the initrd (25 to 110 MB). The started system loads the rest over the network.

```
sudo apt install tetron-netboot          # from https://tetronos.github.io/apt/, or: cargo build --release
tetron-netboot run --iso FULL.iso --out small.iso --tty ttyS4 --ioport 0x30a0
```

It writes `small.iso`, shows the addresses and checksums of the files, and serves them until Ctrl-C. Start the machine from `small.iso`, for example with [tetron-amttui](https://github.com/tetronos/tetron-amttui):

```
tetron-amttui boot NAME small.iso
```

The big ISO is not unpacked: the files are sent directly out of it. Needs `xorriso` and Rust to build. `tetron-netboot --help` shows all options.

## Systems

A system is described by a profile, a small TOML file in `profiles/`. `--profile FILE.toml` uses your own.

| Profile | Loads over HTTP | Tested |
|---|---|---|
| `tetronos-live` | root filesystem, 434 MB | 0.16.0 and 0.16.1 server, in QEMU and on an Intel NUC 13 Pro over AMT |
| `ubuntu-server` | the whole ISO, 4 GB, into memory | 24.04.5 up to the first installer screen, in QEMU with 10 GB of memory. 8 GB were too little |
| `alpine-virt` | kernel modules, 22 MB. Packages come from the internet | 3.25.1 in QEMU |

| Key in a profile | Meaning |
|---|---|
| `title` | text in the boot menu |
| `kernel`, `initrd` | paths inside the ISO |
| `serve` | files for HTTP. `@iso` is the ISO itself, offered as `source.iso` |
| `loader` | more files the boot loader needs. The UEFI loader itself is found without help |
| `cmdline` | kernel options. `{url}` is the folder on the server |
| `extra` | options that belong to this kernel |
| `tested` | where it was seen to work |

An unknown key is an error.

## Installs without anybody in front of the machine

| Option | Use |
|---|---|
| `--add FILE` | puts a file into `/extra` of the small ISO, for example the answers for an installer. The ISO is then readable only by you |
| `--option TEXT` | one more kernel option |
| `--gate FILE` | the machine reports its steps with `GET {url}/status/STEP` and asks with `GET {url}/go` before it erases something. The answer is 403 until FILE exists, then once 200, and FILE is removed |

The machine asks over plain HTTP, so the permission protects against accidents, such as a second start, and not against an attacker on the network.

## Serial console

`--tty` is the name of the port in the started system, `--ioport` its address for the boot menu. On the Intel NUC 13 Pro the port of AMT is `0x30a0`. Its name depends on the kernel options: `ttyS4` with the `8250.nr_uarts=8` of the profiles, `ttyS0` without. `dmesg | grep ttyS` on the machine shows both.

## Limits

- UEFI only. The signed boot loader is copied unchanged, but Secure Boot is not tested.
- Plain HTTP. Anybody on the way can read and change what is sent, so use a network that you trust. Only the listed files are offered, below a folder name that can not be guessed. The program shows the SHA-256 of each file, for a check in the started system.
- With an open AMT console the NUC 13 Pro has only 10 Mbps. 434 MB took 6 minutes.

## Tests

`cargo test` needs `xorriso` and `curl`. `tests/qemu.py` starts a real system in QEMU, its header explains the use.

License: MPL-2.0
