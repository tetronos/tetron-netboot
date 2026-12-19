//! Make the small ISO: boot loader, kernel, initrd and a menu. UEFI only.

use crate::profile::{self, Profile, Serial};
use crate::source;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Name of the medium. A started system can find the small ISO by it.
pub const VOLUME: &str = "TETRON_NETBOOT";

/// Place of the UEFI loader in the small ISO.
const EFI_IMAGE: &str = "efi.img";

/// A folder for the parts, removed at the end. It is next to the result,
/// because there must be room for these files anyway.
struct Work(PathBuf);

impl Work {
    fn new(near: &Path) -> io::Result<Work> {
        let dir = near.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let p = dir.join(format!(".tetron-netboot-{}", std::process::id()));
        std::fs::create_dir(&p)?;
        Ok(Work(p))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The boot menu.
pub fn grub_cfg(p: &Profile, url: &str, serial: Option<&Serial>) -> String {
    let mut s = String::new();
    if let Some((port, speed)) = serial.and_then(|x| Some((x.ioport.as_ref()?, x.speed))) {
        s += &format!("serial --port={port} --speed={speed} --word=8 --parity=no --stop=1\nterminal_input console serial\nterminal_output console serial\n");
    }
    s + &format!(
        "set timeout=5\nmenuentry \"{} (over HTTP)\" {{\n\tlinux {} {}\n\tinitrd {}\n}}\n",
        p.title,
        p.kernel,
        profile::cmdline(p, url, serial),
        p.initrd
    )
}

/// Write the small ISO to `out` and give its size.
pub fn build(iso: &Path, p: &Profile, url: &str, serial: Option<&Serial>, out: &Path) -> Result<u64, String> {
    let fail = |e: io::Error| format!("{}: {e}", out.display());
    profile::plain(url)?;
    if std::fs::canonicalize(out).is_ok_and(|o| o == iso) {
        return Err("the result would overwrite the source ISO".into());
    }
    let work = Work::new(out).map_err(fail)?;
    let tree = work.0.join("tree");
    let mut paths: Vec<&str> = vec![&p.kernel, &p.initrd];
    paths.extend(p.loader.iter().map(String::as_str));
    source::extract(iso, &paths, &tree)?;
    source::uefi_image(iso, &work.0.join("efi.img"))?;
    std::fs::rename(work.0.join("efi.img"), tree.join(EFI_IMAGE)).map_err(fail)?;
    let menu = tree.join("boot/grub");
    std::fs::create_dir_all(&menu).map_err(fail)?;
    std::fs::write(menu.join("grub.cfg"), grub_cfg(p, url, serial)).map_err(fail)?;

    // First to another name: a half written ISO never has the final one.
    let new = work.0.join("new.iso");
    let o = Command::new("xorriso")
        .args(["-no_rc", "-as", "mkisofs", "-quiet", "-V", VOLUME, "-r", "-J", "-o"])
        .arg(&new)
        .args(["-eltorito-alt-boot", "-e", EFI_IMAGE, "-no-emul-boot"])
        .arg(&tree)
        .output()
        .map_err(|e| format!("xorriso: {e}"))?;
    if !o.status.success() {
        return Err(format!("xorriso could not write the ISO:\n{}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    std::fs::rename(&new, out).map_err(fail)?;
    Ok(std::fs::metadata(out).map_err(fail)?.len())
}
