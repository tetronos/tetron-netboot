//! The whole way with a tiny ISO: make it, find files in it, build the small
//! ISO, load over HTTP. Needs `xorriso` and `curl`.

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use tetron_netboot::profile::{self, Serial};
use tetron_netboot::serve::{Event, Server};
use tetron_netboot::bootiso::{self, Extra};
use tetron_netboot::gate::Gate;
use tetron_netboot::source;

/// A folder that is removed at the end.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Content that is different everywhere, so that a wrong place is noticed.
fn data() -> Vec<u8> {
    (0..300_001u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

fn lab(name: &str) -> (Dir, PathBuf) {
    let d = Dir(std::env::temp_dir().join(format!("tetron-netboot-test-{}-{name}", std::process::id())));
    let t = d.0.join("tree");
    for (f, b) in [("live/vmlinuz", b"kernel".to_vec()), ("live/initrd.img", b"initrd".to_vec()), ("live/filesystem.squashfs", data()), ("EFI/boot/bootx64.efi", b"efi".to_vec()), ("boot/grub/x86_64-efi/a.mod", b"mod".to_vec()), ("boot/grub/efi.img", vec![7; 4096]), ("boot/grub/grub.cfg", b"old menu".to_vec()), (".disk/info", b"info".to_vec())] {
        let p = t.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }
    let iso = d.0.join("full.iso");
    let ok = Command::new("xorriso").args(["-as", "mkisofs", "-quiet", "-r", "-J", "-eltorito-alt-boot", "-e", "boot/grub/efi.img", "-no-emul-boot", "-o"]).arg(&iso).arg(&t).status().unwrap().success();
    assert!(ok);
    (d, source::open(&iso).unwrap())
}

fn read(iso: &Path, path: &str) -> Vec<u8> {
    let e = source::find(iso, path).unwrap();
    let mut v = vec![];
    e.copy(0, e.size, &mut v).unwrap();
    v
}

#[test]
fn small_iso_has_the_parts_and_the_new_menu() {
    let (d, iso) = lab("small");
    let p = profile::load("tetronos-live").unwrap();
    let s = Serial { tty: "ttyS4".into(), speed: 115200, ioport: Some("0x30a0".into()) };
    let out = d.0.join("small.iso");
    bootiso::build(&iso, &p, "http://192.0.2.1:8931/abc", &Extra { serial: Some(s), ..Extra::default() }, &out).unwrap();
    assert_eq!(read(&out, "/live/vmlinuz"), b"kernel");
    assert_eq!(read(&out, "/EFI/boot/bootx64.efi"), b"efi");
    let menu = String::from_utf8(read(&out, "/boot/grub/grub.cfg")).unwrap();
    assert!(menu.starts_with("serial --port=0x30a0 --speed=115200 "), "{menu}");
    assert!(menu.contains("fetch=http://192.0.2.1:8931/abc/filesystem.squashfs") && menu.contains("console=ttyS4,115200n8"), "{menu}");
    // The loader of the source, also if it is not visible as a file there.
    assert_eq!(read(&out, "/efi.img"), vec![7; 4096]);
    // The big file stays out, and nothing is left over.
    assert!(source::find(&out, "/live/filesystem.squashfs").is_err());
    let mut left: Vec<_> = std::fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["full.iso", "small.iso", "tree"]);
    // The source is never overwritten, and bad addresses never reach the menu.
    assert!(bootiso::build(&iso, &p, "http://x/y", &Extra::default(), &iso).unwrap_err().contains("overwrite"));
    assert!(bootiso::build(&iso, &p, "http://x/y;reboot", &Extra::default(), &out).is_err());
}

#[test]
fn added_files_and_options() {
    let (d, iso) = lab("extra");
    let (p, out) = (profile::load("tetronos-live").unwrap(), d.0.join("small.iso"));
    let f = d.0.join("install.toml");
    std::fs::write(&f, "secret").unwrap();
    let x = Extra { files: vec![f.clone()], options: vec!["tetronos.unattended".into()], ..Extra::default() };
    bootiso::build(&iso, &p, "http://x/y", &x, &out).unwrap();
    assert_eq!(read(&out, "/extra/install.toml"), b"secret");
    assert!(String::from_utf8(read(&out, "/boot/grub/grub.cfg")).unwrap().contains("console=tty0 tetronos.unattended\n"));
    // Nobody else on this computer reads the secret.
    assert_eq!(std::fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o600);
    let bad = |x: Extra| bootiso::build(&iso, &p, "http://x/y", &x, &out).unwrap_err();
    assert!(bad(Extra { options: vec!["a\nreboot".into()], ..Extra::default() }).contains("not possible"));
    assert!(bad(Extra { files: vec![f.clone(), f.clone()], ..Extra::default() }).contains("two added files"));
    assert!(bad(Extra { files: vec!["/no/such".into()], ..Extra::default() }).contains("/no/such"));
}

#[test]
fn steps_and_permission() {
    let file = std::env::temp_dir().join(format!("tetron-netboot-go-{}", std::process::id()));
    let (_d, url, rx) = served_with("gate", Some(Gate::new(&file).unwrap()));
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(curl(&[&format!("{url}/status/config-read")]), ("200".into(), b"ok\n".to_vec()));
    assert!(matches!(next(), Event::Stage { stage, .. } if stage == "config-read"));
    assert_eq!(curl(&[&format!("{url}/status/BAD")]).0, "404");
    assert!(matches!(next(), Event::Refused { .. }));
    let go = format!("{url}/go");
    assert_eq!((curl(&[&go]).0, curl(&[&go]).0), ("403".into(), "403".into()));
    assert!(matches!(next(), Event::Asked { go: false, .. }));
    std::fs::write(&file, "").unwrap();
    // Looking is not asking.
    assert_eq!(curl(&["-I", &go]).0, "404");
    assert!(matches!(next(), Event::Refused { .. }));
    assert_eq!(curl(&[&go]), ("200".into(), b"go\n".to_vec()));
    assert!(matches!(next(), Event::Asked { go: true, .. }));
    assert_eq!(curl(&[&go]).0, "403");
}

#[test]
fn what_is_missing_is_named() {
    let (_d, iso) = lab("missing");
    assert!(source::find(&iso, "/live/none").unwrap_err().contains("/live/none"));
    assert!(source::find(&iso, "/live").is_err());
    assert!(source::open(Path::new("/no/such.iso")).is_err());
    // The ISO as a whole.
    let e = source::find(&iso, "@iso").unwrap();
    assert_eq!((e.size, e.path.as_str()), (std::fs::metadata(&iso).unwrap().len(), "/source.iso"));
}

fn curl(args: &[&str]) -> (String, Vec<u8>) {
    let o = Command::new("curl").args(["-s", "-q", "--max-time", "10", "-w", "%{stderr}%{http_code}"]).args(args).output().unwrap();
    (String::from_utf8_lossy(&o.stderr).into_owned(), o.stdout)
}

fn served(name: &str) -> (Dir, String, Receiver<Event>) {
    served_with(name, None)
}

fn served_with(name: &str, gate: Option<Gate>) -> (Dir, String, Receiver<Event>) {
    let (d, iso) = lab(name);
    let e = source::find(&iso, "/live/filesystem.squashfs").unwrap();
    let at: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let s = Server::bind(at, "secret", vec![e], gate).unwrap();
    let url = s.url().unwrap();
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    std::thread::spawn(move || s.run(move |e| drop(tx.lock().unwrap().send(e))));
    (d, url, rx)
}

#[test]
fn loading_whole_and_in_parts() {
    let (_d, url, rx) = served("load");
    let f = format!("{url}/filesystem.squashfs");
    let all = data();
    assert_eq!(curl(&[&f]), ("200".into(), all.clone()));
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Started { size: 300_001, .. })));
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Finished { size: 300_001, .. })));
    // As a download that continues after a break.
    assert_eq!(curl(&["-r", "299000-", &f]), ("206".into(), all[299_000..].to_vec()));
    assert_eq!(curl(&["-r", "2047-2049", &f]), ("206".into(), all[2047..2050].to_vec()));
    assert_eq!(curl(&["-r", "400000-", &f]).0, "416");
    let (code, head) = curl(&["-I", &f]);
    assert!(code == "200" && String::from_utf8_lossy(&head).contains("Content-Length: 300001"));
}

#[test]
fn only_the_listed_files() {
    let (_d, url, rx) = served("only");
    let base = url.strip_suffix("/secret").unwrap();
    for p in ["/", "/secret", "/secret/", "/secret/vmlinuz", "/filesystem.squashfs", "/secretfilesystem.squashfs", "/secret/../../etc/passwd", "/secret/live/filesystem.squashfs"] {
        assert_eq!(curl(&["--path-as-is", &format!("{base}{p}")]).0, "404", "{p}");
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Refused { .. })));
    }
    // Without a gate there is nothing to ask.
    assert_eq!(curl(&[&format!("{url}/go")]).0, "404");
    assert_eq!(curl(&["-X", "POST", "-d", "x", &format!("{url}/filesystem.squashfs")]).0, "405");
    assert!(Server::bind("127.0.0.1:0".parse().unwrap(), "a/b", vec![], None).is_err());
}
