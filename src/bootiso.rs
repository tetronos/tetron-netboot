//! Make the small ISO: boot loader, kernel, initrd and a menu. UEFI only.

use crate::profile::{self, Profile, Serial};
use crate::source;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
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
        // Closed for others from the start: added files can hold secrets.
        std::fs::DirBuilder::new().mode(0o700).create(&p)?;
        Ok(Work(p))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What is different for one machine or one install.
#[derive(Debug, Clone, Default)]
pub struct Extra {
    pub serial: Option<Serial>,
    /// Files that are put into the folder `EXTRA` of the small ISO.
    pub files: Vec<PathBuf>,
    /// More kernel options.
    pub options: Vec<String>,
}

/// Folder on the small ISO for files that were added.
pub const EXTRA: &str = "extra";

/// The boot menu.
pub fn grub_cfg(p: &Profile, url: &str, x: &Extra) -> String {
    let serial = x.serial.as_ref();
    let mut s = String::new();
    if let Some((port, speed)) = serial.and_then(|x| Some((x.ioport.as_ref()?, x.speed))) {
        s += &format!("serial --port={port} --speed={speed} --word=8 --parity=no --stop=1\nterminal_input console serial\nterminal_output console serial\n");
    }
    s + &format!(
        "set timeout=5\nmenuentry \"{} (over HTTP)\" {{\n\tlinux {} {}\n\tinitrd {}\n}}\n",
        p.title,
        p.kernel,
        [vec![profile::cmdline(p, url, serial)], x.options.clone()].concat().join(" "),
        p.initrd
    )
}

/// Write the small ISO to `out` and give its size.
pub fn build(iso: &Path, p: &Profile, url: &str, x: &Extra, out: &Path) -> Result<u64, String> {
    let fail = |e: io::Error| format!("{}: {e}", out.display());
    profile::plain(url)?;
    x.options.iter().try_for_each(|o| profile::plain(o))?;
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
    std::fs::write(menu.join("grub.cfg"), grub_cfg(p, url, x)).map_err(fail)?;
    if !x.files.is_empty() {
        let dir = tree.join(EXTRA);
        std::fs::create_dir_all(&dir).map_err(fail)?;
        for f in &x.files {
            let name = f.file_name().ok_or(format!("{}: not a file", f.display()))?;
            if dir.join(name).exists() {
                return Err(format!("{}: two added files have this name", f.display()));
            }
            std::fs::copy(f, dir.join(name)).map_err(|e| format!("{}: {e}", f.display()))?;
        }
    }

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
    if !x.files.is_empty() {
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o600)).map_err(fail)?;
    }
    std::fs::rename(&new, out).map_err(fail)?;
    Ok(std::fs::metadata(out).map_err(fail)?.len())
}
