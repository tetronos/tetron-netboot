//! The command line of tetron-netboot.

use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tetron_netboot::bootiso::{self, Extra};
use tetron_netboot::gate::Gate;
use tetron_netboot::profile::{self, Profile, Serial};
use tetron_netboot::serve::{self, Event, Server};
use tetron_netboot::source::{self, Entry};

const HELP: &str = "\
tetron-netboot: make a small boot ISO from a big one and serve the rest over HTTP

usage: tetron-netboot run   --iso FILE --out SMALL.iso [options]
       tetron-netboot build --iso FILE --out SMALL.iso --path NAME [options]
       tetron-netboot serve --iso FILE --path NAME [options]
       tetron-netboot sums  --iso FILE [--profile NAME]
       tetron-netboot profiles

run       makes the small ISO and then serves the files until Ctrl-C
build     only makes the small ISO, serve only serves. Both need the same
          --bind, --port and --path, because the address is in the small ISO
sums      shows the SHA-256 of the files that would be served
profiles  shows the systems that are known

Start the machine from SMALL.iso, for example with a virtual CD over Intel AMT
or a BMC. Keep serving until the system is up.

Options:
  --iso FILE        the full ISO. It is only read, and the files are sent
                    directly out of it
  --out FILE        where the small ISO goes. An existing file is replaced
  --profile NAME    a known system, or the path of a .toml file
                    (default tetronos-live)
  --tty NAME        serial port for a console in the started system, such as
                    ttyS4 (default: only the screen)
  --ioport ADDRESS  I/O address of this port for the boot menu, such as 0x30a0
  --speed BAUD      its speed (default 115200)
  --bind ADDRESS    address of this computer that the machine can reach
                    (default: the one used for the default route)
  --port N          (default 8931)
  --path NAME       folder name in the URL (default: a random one)

For an install without anybody in front of the machine:
  --add FILE        put this file into the folder /extra of the small ISO, which
                    is then readable only by you. Can be given several times
  --option TEXT     one more kernel option. Can be given several times
  --gate FILE       the machine can report its steps (GET URL/status/STEP) and
                    ask for permission (GET URL/go). The answer is no (403)
                    until FILE exists, then once yes, and FILE is removed

  -V, --version     show the version
  -h, --help        show this text

Plain HTTP: anybody on the way can read and change what is sent. Use a network
that you trust, and compare the SHA-256 that is shown.
";

#[derive(Default)]
struct Args {
    iso: Option<PathBuf>,
    out: Option<PathBuf>,
    profile: Option<String>,
    tty: Option<String>,
    ioport: Option<String>,
    speed: Option<u32>,
    bind: Option<IpAddr>,
    port: Option<u16>,
    path: Option<String>,
    add: Vec<PathBuf>,
    option: Vec<String>,
    gate: Option<PathBuf>,
}

fn parse(mut list: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args::default();
    while let Some(k) = list.next() {
        let mut v = || list.next().filter(|v| !v.is_empty()).ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--iso" => a.iso = Some(v()?.into()),
            "--out" => a.out = Some(v()?.into()),
            "--profile" => a.profile = Some(v()?),
            "--tty" => a.tty = Some(v()?),
            "--ioport" => a.ioport = Some(v()?),
            "--speed" => a.speed = Some(v()?.parse().map_err(|_| "--speed must be a number")?),
            "--bind" => a.bind = Some(v()?.parse().map_err(|_| "--bind must be an IP address")?),
            "--port" => a.port = Some(v()?.parse().map_err(|_| "--port must be a number up to 65535")?),
            "--path" => a.path = Some(v()?),
            "--add" => a.add.push(v()?.into()),
            "--option" => a.option.push(v()?),
            "--gate" => a.gate = Some(v()?.into()),
            _ => return Err(format!("unknown option {k}, see --help")),
        }
    }
    Ok(a)
}

impl Args {
    /// The serial port. Its values end up in the boot menu, so they are checked.
    fn serial(&self) -> Result<Option<Serial>, String> {
        let Some(tty) = self.tty.clone() else {
            return if self.ioport.is_some() || self.speed.is_some() { Err("--ioport and --speed need --tty".into()) } else { Ok(None) };
        };
        if !tty.starts_with("tty") || !tty.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(format!("--tty {tty}: a name such as ttyS0"));
        }
        if let Some(p) = &self.ioport
            && !p.strip_prefix("0x").is_some_and(|h| (1..=4).contains(&h.len()) && h.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(format!("--ioport {p}: an address such as 0x30a0"));
        }
        Ok(Some(Serial { tty, speed: self.speed.unwrap_or(115200), ioport: self.ioport.clone() }))
    }

    fn address(&self) -> Result<SocketAddr, String> {
        // This address is only used to ask for the way to the internet.
        let ip = self.bind.or_else(|| serve::own_address("192.0.2.1")).ok_or("this computer has no default route, use --bind")?;
        // The machine gets this address as a place to load from.
        if ip.is_unspecified() {
            return Err("--bind needs the address the machine can reach, not all addresses".into());
        }
        match self.port.unwrap_or(8931) {
            0 => Err("--port 0 is not possible".into()),
            p => Ok(SocketAddr::new(ip, p)),
        }
    }
}

fn say(text: &str) {
    println!("{text}");
    let _ = io::stdout().flush();
}

fn mb(n: u64) -> String {
    if n < 1_000_000 { format!("{n} bytes") } else { format!("{} MB", n / 1_000_000) }
}

/// What happens on the server, with the time of day.
fn show(e: Event) {
    let what = match e {
        Event::Started { client, file, size } => format!("{client} loads {file}, {}", mb(size)),
        Event::Progress { client, file, sent, size } => format!("{client} {file}: {} of {} ({} %)", mb(sent), mb(size), sent * 100 / size.max(1)),
        Event::Finished { client, file, size, time } => format!("{client} {file}: all {} sent in {} s", mb(size), time.as_secs()),
        Event::Broken { client, file, sent, size } => format!("{client} {file}: BROKEN OFF after {} of {}", mb(sent), mb(size)),
        Event::Refused { client, why } => format!("{client} refused, {why}"),
        Event::Stage { client, stage } => format!("{client} stage {stage}"),
        Event::Asked { client, go: false } => format!("{client} asks for permission, not given yet"),
        Event::Asked { client, go: true } => format!("{client} got the permission to go on"),
    };
    say(&format!("{} {what}", clock()));
}

/// The local time of day. The standard library has none, `date` does.
fn clock() -> String {
    let o = std::process::Command::new("date").arg("+%T").output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

fn build(iso: &Path, p: &Profile, url: &str, x: &Extra, out: &Path) -> Result<(), String> {
    let size = bootiso::build(iso, p, url, x, out)?;
    say(&format!("made {}, {}", out.display(), mb(size)));
    Ok(())
}

fn work() -> Result<(), String> {
    let mut list = std::env::args().skip(1);
    let what = list.next().unwrap_or_default();
    match what.as_str() {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            return Ok(());
        }
        "-V" | "--version" => {
            println!("tetron-netboot {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "profiles" => {
            for p in profile::builtin() {
                let t = if p.tested.is_empty() { "untested".into() } else { format!("tested: {}", p.tested.join("; ")) };
                println!("{:<16} {} ({t})", p.name, p.title);
            }
            return Ok(());
        }
        "run" | "build" | "serve" | "sums" => {}
        "" => return Err("say what to do, see --help".into()),
        x => return Err(format!("unknown command {x}, see --help")),
    }
    let rest: Vec<String> = list.collect();
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        print!("{HELP}");
        return Ok(());
    }
    let a = parse(rest.into_iter())?;
    let p = profile::load(a.profile.as_deref().unwrap_or("tetronos-live"))?;
    let extra = Extra { serial: a.serial()?, files: a.add.clone(), options: a.option.clone() };
    let iso = source::open(a.iso.as_deref().ok_or("--iso is missing")?)?;
    if what == "sums" {
        for f in &p.serve {
            say(&format!("{}  {}", source::find(&iso, f)?.sha256()?, profile::file_name(f)));
        }
        return Ok(());
    }
    let at = a.address()?;
    let folder = match a.path.clone() {
        Some(x) => x,
        // Two commands must agree on it, and a random one can not be known.
        None if what != "run" => return Err(format!("{what} needs --path")),
        None => serve::random_name().map_err(|e| e.to_string())?,
    };
    if p.tested.is_empty() {
        say(&format!("note: the profile {} is untested", p.name));
    }
    // The files are looked up first: a wrong ISO is noticed before any work.
    let files: Vec<Entry> = p.serve.iter().map(|f| source::find(&iso, f)).collect::<Result<_, _>>()?;
    // Before the ISO is made as well: the port can be in use.
    let server = Server::bind(at, &folder, files.clone(), a.gate.as_deref().map(Gate::new).transpose()?)?;
    let url = server.url().map_err(|e| e.to_string())?;
    if what != "serve" {
        build(&iso, &p, &url, &extra, a.out.as_deref().ok_or("--out is missing")?)?;
    } else if a.out.is_some() {
        return Err("serve makes no ISO, --out is not possible".into());
    }
    for f in &files {
        // 10 Mbps is what an Intel AMT machine uses while its console is open.
        say(&format!("{url}/{}", profile::file_name(&f.path)));
        say(&format!("  {}, about {} s at 1 Gbps, {} min at 10 Mbps", mb(f.size), f.size / 110_000_000 + 1, f.size / 1_100_000 / 60 + 1));
        say(&format!("  sha256 {}", f.sha256()?));
    }
    if what == "build" {
        return Ok(());
    }
    say("serving. Ctrl-C ends it, but not before the system is up.");
    server.run(show)
}

fn main() -> ExitCode {
    match work() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tetron-netboot: {e}");
            ExitCode::FAILURE
        }
    }
}
