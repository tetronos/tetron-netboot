//! What has to be known about a system to start it this way. It is data and not
//! code, so that a new system needs only a new file.

use std::path::Path;
use toml_edit::{DocumentMut, Item};

/// In `serve`: the source ISO itself.
pub const WHOLE: &str = "@iso";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// File name without `.toml`.
    pub name: String,
    /// Shown in the boot menu.
    pub title: String,
    /// Paths inside the source ISO.
    pub kernel: String,
    pub initrd: String,
    /// Files that are offered over HTTP. `@iso` is the source ISO itself, under
    /// the name `source.iso`.
    pub serve: Vec<String>,
    /// Files and folders the boot loader needs, copied to the same place. The
    /// loader itself is found without help: an ISO says where it is.
    pub loader: Vec<String>,
    /// Kernel options. `{url}` is the folder on the HTTP server.
    pub cmdline: String,
    /// More kernel options, which belong to this kernel and not to the machine.
    pub extra: String,
    /// Where it was seen to work. Empty: untested.
    pub tested: Vec<String>,
}

/// The serial port of the machine, for a console during the start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Serial {
    /// Name in the system, for example `ttyS4`.
    pub tty: String,
    pub speed: u32,
    /// I/O address for the boot loader, for example `0x30a0`. Without it the
    /// boot menu is only on the screen.
    pub ioport: Option<String>,
}

/// The profiles that are part of the program.
const BUILTIN: [(&str, &str); 3] = [
    ("tetronos-live", include_str!("../profiles/tetronos-live.toml")),
    ("ubuntu-server", include_str!("../profiles/ubuntu-server.toml")),
    ("alpine-virt", include_str!("../profiles/alpine-virt.toml")),
];

pub fn builtin() -> Vec<Profile> {
    BUILTIN.iter().map(|(n, t)| parse(n, t).expect("a built-in profile is right")).collect()
}

/// A name of a built-in profile, or the path of a file.
pub fn load(which: &str) -> Result<Profile, String> {
    if let Some(p) = builtin().into_iter().find(|p| p.name == which) {
        return Ok(p);
    }
    // A name without a folder or an ending was meant as a built-in one.
    if !which.contains('/') && !which.ends_with(".toml") {
        let names: Vec<String> = builtin().into_iter().map(|p| p.name).collect();
        return Err(format!("no profile {which}. There are: {}. Or give the path of a .toml file", names.join(", ")));
    }
    let text = std::fs::read_to_string(which).map_err(|e| format!("{which}: {e}"))?;
    let name = Path::new(which).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    parse(&name, &text).map_err(|e| format!("{which}: {e}"))
}

/// Read a profile. An unknown key is an error, because it is mostly a spelling
/// mistake, and the machine would then start without that setting.
pub fn parse(name: &str, text: &str) -> Result<Profile, String> {
    const KEYS: [&str; 8] = ["title", "kernel", "initrd", "serve", "loader", "cmdline", "extra", "tested"];
    let doc: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    if let Some((k, _)) = doc.iter().find(|(k, _)| !KEYS.contains(k)) {
        return Err(format!("unknown key {k}"));
    }
    let string = |k: &str| match doc.get(k) {
        None => Ok(None),
        Some(v) => v.as_str().map(|s| Some(s.to_string())).ok_or(format!("{k} must be a text")),
    };
    let need = |k: &str| string(k)?.filter(|s| !s.is_empty()).ok_or(format!("{k} is missing"));
    let list = |k: &str| -> Result<Vec<String>, String> {
        let Some(v) = doc.get(k) else { return Ok(vec![]) };
        let a = v.as_array().ok_or(format!("{k} must be a list"))?;
        a.iter().map(|x| x.as_str().map(str::to_string).ok_or(format!("{k} must be a list of texts"))).collect()
    };
    let p = Profile {
        name: name.to_string(),
        title: string("title")?.unwrap_or_else(|| name.to_string()),
        kernel: need("kernel")?,
        initrd: need("initrd")?,
        serve: list("serve")?,
        loader: list("loader")?,
        cmdline: need("cmdline")?,
        extra: string("extra")?.unwrap_or_default(),
        tested: match doc.get("tested") {
            // One text is easier to write than a list with one text.
            Some(Item::Value(v)) if v.is_str() => vec![v.as_str().unwrap_or_default().to_string()],
            _ => list("tested")?,
        },
    };
    validate(&p)?;
    Ok(p)
}

fn validate(p: &Profile) -> Result<(), String> {
    for path in [&p.kernel, &p.initrd].into_iter().chain(p.serve.iter().filter(|s| *s != WHOLE)).chain(&p.loader) {
        // They are used below a folder of ours and in the boot menu.
        if !path.starts_with('/') || path.split('/').any(|s| s == "..") {
            return Err(format!("{path}: paths inside the ISO start with / and have no .."));
        }
        plain(path)?;
        if path.contains(' ') {
            return Err(format!("{path}: no spaces"));
        }
    }
    if p.serve.is_empty() {
        return Err("serve is empty: nothing would come over HTTP".into());
    }
    if !p.cmdline.contains("{url}") {
        return Err("cmdline has no {url}: the system would not find its files".into());
    }
    let mut names: Vec<&str> = p.serve.iter().map(|s| file_name(s)).collect();
    names.sort_unstable();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err("serve has the same file name twice".into());
    }
    plain(&p.title)?;
    plain(&p.cmdline.replace("{url}", ""))?;
    plain(&p.extra)
}

/// These characters have a meaning in the menu file of GRUB. A value with one
/// of them could change the menu instead of being part of it.
pub fn plain(s: &str) -> Result<(), String> {
    match s.chars().find(|c| c.is_control() || !c.is_ascii() || "\"'\\;$&|<>{}#".contains(*c)) {
        Some(c) => Err(format!("{s:?}: the character {c:?} is not possible here")),
        None => Ok(()),
    }
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// All kernel options for this machine.
pub fn cmdline(p: &Profile, url: &str, serial: Option<&Serial>) -> String {
    let mut s = p.cmdline.replace("{url}", url);
    if !p.extra.is_empty() {
        s += " ";
        s += &p.extra;
    }
    // The last console is the main one. That is the serial port, if there is
    // one, because somebody asked for it.
    s += " console=tty0";
    if let Some(x) = serial {
        s += &format!(" console={},{}n8", x.tty, x.speed);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_profiles_are_right() {
        assert!(builtin().iter().any(|p| p.name == "tetronos-live"));
        assert!(load("tetronos-live").is_ok());
        assert!(load("other").unwrap_err().contains("tetronos-live"));
    }

    #[test]
    fn mistakes_are_named() {
        let good = BUILTIN[0].1;
        for (from, to, say) in [
            ("cmdline =", "cmdlin =", "unknown key cmdlin"),
            ("{url}", "url", "{url}"),
            ("\"/live/vmlinuz\"", "\"live/vmlinuz\"", "start with /"),
            ("\"/live/vmlinuz\"", "\"/live/../../x\"", "start with /"),
            ("boot=live", "boot=live;reboot", "';'"),
            ("\"8250.nr_uarts=8\"", "8", "extra must be a text"),
            ("[\"/live/filesystem.squashfs\"]", "[]", "serve is empty"),
            ("[\"/live/filesystem.squashfs\"]", "[\"/a/x\", \"/b/x\"]", "twice"),
        ] {
            assert!(good.contains(from), "{from}");
            let e = parse("t", &good.replacen(from, to, 1)).unwrap_err();
            assert!(e.contains(say), "{e}");
        }
    }

    #[test]
    fn kernel_options() {
        let p = load("tetronos-live").unwrap();
        let s = Serial { tty: "ttyS4".into(), speed: 115200, ioport: None };
        let c = cmdline(&p, "http://192.0.2.1:8931/abc", Some(&s));
        assert!(c.contains(" fetch=http://192.0.2.1:8931/abc/filesystem.squashfs "), "{c}");
        assert!(c.ends_with("8250.nr_uarts=8 console=tty0 console=ttyS4,115200n8"), "{c}");
        assert!(cmdline(&p, "x", None).ends_with("console=tty0"));
    }
}
