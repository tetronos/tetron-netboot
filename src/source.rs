//! Look into the source ISO with `xorriso`.
//!
//! A file in an ISO lies in one piece (or in a few, above 4 GB). When its place
//! is known, it can be sent directly out of the ISO, without a copy.

use crate::profile::WHOLE;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Size of a block of an ISO.
const BLOCK: u64 = 2048;

/// A file inside an ISO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub iso: PathBuf,
    /// Path in the ISO.
    pub path: String,
    pub size: u64,
    /// Where it is: offset and length in bytes, in order.
    parts: Vec<(u64, u64)>,
}

/// Run `xorriso` on the ISO. It writes a lot that is no error, so its messages
/// are shown only if it fails.
fn xorriso(iso: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("xorriso")
        // No start files of the user, they could change what it does.
        .args(["-no_rc", "-abort_on", "FAILURE", "-osirrox", "on", "-indev"])
        .arg(iso)
        .args(args)
        .stdin(Stdio::null())
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("xorriso: {e} (package xorriso)"))?;
    if o.status.success() {
        return Ok(String::from_utf8_lossy(&o.stdout).into_owned());
    }
    let text = String::from_utf8_lossy(&o.stderr).into_owned();
    let why = text.lines().find(|l| l.contains("FAILURE") || l.contains("FATAL")).unwrap_or("it failed").trim().to_string();
    Err(format!("xorriso: {why}"))
}

/// Full path of the ISO, for everything that comes later.
pub fn open(iso: &Path) -> Result<PathBuf, String> {
    let p = std::fs::canonicalize(iso).map_err(|e| format!("{}: {e}", iso.display()))?;
    if !p.is_file() {
        return Err(format!("{}: not a file", iso.display()));
    }
    Ok(p)
}

/// Find a file in the ISO, or the ISO itself.
pub fn find(iso: &Path, path: &str) -> Result<Entry, String> {
    if path == WHOLE {
        let size = std::fs::metadata(iso).map_err(|e| format!("{}: {e}", iso.display()))?.len();
        return Ok(Entry { iso: iso.into(), path: "/source.iso".into(), size, parts: vec![(0, size)] });
    }
    let text = xorriso(iso, &["-find", path, "-type", "f", "-exec", "report_lba", "--"]).map_err(|e| format!("{path}: {e}"))?;
    parse_lba(iso, path, &text).ok_or(format!("{path} is not a file in {}", iso.display()))
}

/// Lines such as `File data lba:  0 , 93438 , 81510 , 166932480 , '/a/b'`:
/// number of the piece, first block, blocks, size of the whole file, name.
fn parse_lba(iso: &Path, path: &str, text: &str) -> Option<Entry> {
    let mut parts = vec![];
    let mut size = 0;
    for l in text.lines() {
        let Some(rest) = l.strip_prefix("File data lba:") else { continue };
        let f: Vec<&str> = rest.splitn(5, ',').map(str::trim).collect();
        if f.len() != 5 || f[4] != format!("'{path}'") {
            continue;
        }
        let (start, blocks) = (f[1].parse::<u64>().ok()?, f[2].parse::<u64>().ok()?);
        size = f[3].parse().ok()?;
        parts.push((start * BLOCK, blocks * BLOCK));
    }
    // The last block is mostly not full.
    let room: u64 = parts.iter().map(|p| p.1).sum();
    let last = parts.last_mut()?;
    last.1 = last.1.checked_sub(room.checked_sub(size)?)?;
    Some(Entry { iso: iso.into(), path: path.into(), size, parts })
}

/// Copy files and folders out of the ISO, to the same place below `to`.
pub fn extract(iso: &Path, paths: &[&str], to: &Path) -> Result<(), String> {
    for p in paths {
        let target = to.join(p.trim_start_matches('/'));
        let target = target.to_str().ok_or("this folder name is not possible")?;
        xorriso(iso, &["-extract", p, target]).map_err(|e| format!("{p}: {e}"))?;
        // Everything in an ISO is read-only, folders too. The next file could
        // not be put into such a folder, and nobody could remove it.
        let ok = Command::new("chmod").args(["-R", "u+w"]).arg(to).status().is_ok_and(|s| s.success());
        if !ok {
            return Err(format!("{}: can not be made writable", to.display()));
        }
    }
    Ok(())
}

/// Copy the image with the UEFI boot loader to `out`. An ISO has a list of its
/// start images. This one is not always visible as a file.
pub fn uefi_image(iso: &Path, out: &Path) -> Result<(), String> {
    let dir = out.with_extension("images");
    xorriso(iso, &["-extract_boot_images", dir.to_str().ok_or("this folder name is not possible")?])?;
    let found = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        // For example eltorito_img2_uefi.img
        .find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("eltorito_img") && n.ends_with("_uefi.img")));
    let image = found.ok_or("this ISO has no boot loader for UEFI")?;
    std::fs::copy(image, out).map(drop).map_err(|e| e.to_string())
}

impl Entry {
    /// Read the bytes from `from` up to (not including) `to` into `out`.
    pub fn copy(&self, from: u64, to: u64, out: &mut impl Write) -> io::Result<u64> {
        let mut f = File::open(&self.iso)?;
        let (mut at, mut done) = (0, 0);
        for (offset, len) in &self.parts {
            let (a, b) = (from.max(at), to.min(at + len));
            if a < b {
                f.seek(SeekFrom::Start(offset + a - at))?;
                let n = io::copy(&mut (&mut f).take(b - a), out)?;
                done += n;
                // The ISO was cut off or replaced meanwhile.
                if n != b - a {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the ISO is shorter than before"));
                }
            }
            at += len;
        }
        Ok(done)
    }

    /// SHA-256 as hex, from the program `sha256sum`.
    pub fn sha256(&self) -> Result<String, String> {
        let fail = |e: io::Error| format!("sha256sum: {e}");
        let mut c = Command::new("sha256sum").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(fail)?;
        // Dropping the pipe at the end tells it that this was all.
        let sent = self.copy(0, self.size, &mut c.stdin.take().expect("it is a pipe"));
        let o = c.wait_with_output().map_err(fail)?;
        sent.map_err(fail)?;
        let text = String::from_utf8_lossy(&o.stdout);
        text.split_whitespace().next().filter(|s| s.len() == 64).map(str::to_string).ok_or("sha256sum gave no checksum".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_of_a_file() {
        let t = "Report layout: xt , Startlba ,   Blocks , Filesize , ISO image path\n\
                 File data lba:  0 ,        2 ,        1 ,     3000 , '/a, b'\n\
                 File data lba:  1 ,        9 ,        1 ,     3000 , '/a, b'\n\
                 File data lba:  0 ,       20 ,        1 ,        5 , '/other'\n";
        let e = parse_lba(Path::new("x"), "/a, b", t).unwrap();
        assert_eq!((e.size, e.parts), (3000, vec![(4096, 2048), (9 * 2048, 952)]));
        assert!(parse_lba(Path::new("x"), "/none", t).is_none());
    }
}
