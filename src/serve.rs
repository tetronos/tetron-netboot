//! A small HTTP server for a few files that lie in an ISO.
//!
//! It answers GET and HEAD for exactly the files it was given, below one folder
//! name that is hard to guess. Everything else is "not found".

use crate::gate::{self, Answer, Gate};
use crate::profile::file_name;
use crate::source::Entry;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Longest request that is read, and the longest silence of a client.
const MAX_REQUEST: u64 = 16 * 1024;
const SILENCE: Duration = Duration::from_secs(120);
/// Connections at the same time. More are closed at once.
const MAX_CLIENTS: usize = 64;

/// What happened, for the one who started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A file is being sent: name, size of the part that was asked for.
    Started { client: IpAddr, file: String, size: u64 },
    Progress { client: IpAddr, file: String, sent: u64, size: u64 },
    Finished { client: IpAddr, file: String, size: u64, time: Duration },
    /// The client went away before the end.
    Broken { client: IpAddr, file: String, sent: u64, size: u64 },
    Refused { client: IpAddr, why: String },
    /// The machine says which step it has reached.
    Stage { client: IpAddr, stage: String },
    /// The machine asked for the permission to go on.
    Asked { client: IpAddr, go: bool },
}

pub struct Server {
    listener: TcpListener,
    folder: String,
    files: Vec<Entry>,
    gate: Option<Gate>,
}

/// The address this computer uses towards `to`. Nothing is sent: for UDP this
/// only chooses the way.
pub fn own_address(to: &str) -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect((to, 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|a| !a.is_unspecified())
}

/// A folder name that nobody on the network can guess.
pub fn random_name() -> io::Result<String> {
    let mut b = [0u8; 12];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

impl Server {
    pub fn bind(at: SocketAddr, folder: &str, files: Vec<Entry>, gate: Option<Gate>) -> Result<Server, String> {
        if folder.is_empty() || !folder.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            return Err(format!("{folder:?}: only letters, digits, - and _ are possible as a folder name"));
        }
        let listener = TcpListener::bind(at).map_err(|e| format!("{at}: {e}"))?;
        Ok(Server { listener, folder: folder.into(), files, gate })
    }

    /// Address of the folder with the files.
    pub fn url(&self) -> io::Result<String> {
        Ok(format!("http://{}/{}", self.listener.local_addr()?, self.folder))
    }

    /// Serve until the program ends.
    pub fn run(self, say: impl Fn(Event) + Send + Sync + 'static) -> ! {
        let (me, say, clients) = (Arc::new(self), Arc::new(say), Arc::new(AtomicUsize::new(0)));
        loop {
            let Ok((s, from)) = me.listener.accept() else {
                // For example too many open files. It gets better by itself.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            if clients.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
                clients.fetch_sub(1, Ordering::SeqCst);
                say(Event::Refused { client: from.ip(), why: "too many connections".into() });
                continue;
            }
            let (me, say, clients) = (me.clone(), say.clone(), clients.clone());
            std::thread::spawn(move || {
                // An error here is a client that went away. It asks again.
                let _ = me.answer(s, from.ip(), &*say);
                clients.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }

    fn answer(&self, s: TcpStream, client: IpAddr, say: &dyn Fn(Event)) -> io::Result<()> {
        s.set_read_timeout(Some(SILENCE))?;
        s.set_write_timeout(Some(SILENCE))?;
        let mut lines = BufReader::new((&s).take(MAX_REQUEST)).lines();
        let first = lines.next().unwrap_or(Ok(String::new()))?;
        let mut range = None;
        for l in lines {
            let l = l?;
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':')
                && k.eq_ignore_ascii_case("range")
            {
                range = Some(v.trim().to_string());
            }
        }
        let mut words = first.split(' ');
        let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        let reply = |status: &str, more: &str| (&s).write_all(format!("HTTP/1.1 {status}\r\nServer: tetron-netboot\r\nConnection: close\r\n{more}\r\n").as_bytes());
        let text = |t: &str| {
            reply("200 OK", &format!("Content-Type: text/plain\r\nContent-Length: {}\r\n", t.len()))?;
            (&s).write_all(t.as_bytes())
        };
        let refuse = |status: &str| {
            // Text of a stranger: shown without control characters, and short.
            let what: String = first.chars().filter(|c| !c.is_control()).take(80).collect();
            say(Event::Refused { client, why: format!("{status}: {what}") });
            reply(status, "Content-Length: 0\r\n")
        };
        if !matches!(method, "GET" | "HEAD") {
            return refuse("405 Method Not Allowed");
        }
        let name = path.strip_prefix('/').and_then(|p| p.strip_prefix(self.folder.as_str())).and_then(|p| p.strip_prefix('/'));
        // Steps and the permission, only if this is an install with a gate.
        if let (Some(g), Some(n), "GET") = (&self.gate, name, method) {
            if let Some(stage) = n.strip_prefix("status/").filter(|s| gate::is_stage(s)) {
                say(Event::Stage { client, stage: stage.into() });
                return text("ok\n");
            }
            if n == "go" {
                return match g.ask() {
                    Answer::Go => {
                        say(Event::Asked { client, go: true });
                        text("go\n")
                    }
                    Answer::Wait { first } => {
                        if first {
                            say(Event::Asked { client, go: false });
                        }
                        reply("403 Forbidden", "Content-Length: 0\r\n")
                    }
                };
            }
        }
        let Some(e) = name.and_then(|n| self.files.iter().find(|e| file_name(&e.path) == n)) else {
            return refuse("404 Not Found");
        };
        // Part of a file: a download that continues after a break.
        let (from, to, status) = match range.as_deref().map(|r| parse_range(r, e.size)) {
            None | Some(Range::Ignore) => (0, e.size, "200 OK"),
            Some(Range::Part(a, b)) => (a, b, "206 Partial Content"),
            Some(Range::Outside) => {
                return reply("416 Range Not Satisfiable", &format!("Content-Range: bytes */{}\r\nContent-Length: 0\r\n", e.size));
            }
        };
        let mut head = format!("Content-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n", to - from);
        if status.starts_with("206") {
            head += &format!("Content-Range: bytes {from}-{}/{}\r\n", to - 1, e.size);
        }
        reply(status, &head)?;
        if method == "HEAD" {
            return Ok(());
        }
        let (file, size, begin) = (file_name(&e.path).to_string(), to - from, Instant::now());
        say(Event::Started { client, file: file.clone(), size });
        let mut out = Counting { to: &s, sent: 0, size, shown: Instant::now(), tell: |sent| say(Event::Progress { client, file: file.clone(), sent, size }) };
        let r = e.copy(from, to, &mut out);
        let sent = out.sent;
        match r {
            Ok(_) => say(Event::Finished { client, file, size, time: begin.elapsed() }),
            Err(_) => say(Event::Broken { client, file, sent, size }),
        }
        Ok(())
    }
}

/// Counts what is sent and tells it every few seconds.
struct Counting<'a, F: Fn(u64)> {
    to: &'a TcpStream,
    sent: u64,
    size: u64,
    shown: Instant,
    tell: F,
}

impl<F: Fn(u64)> Write for Counting<'_, F> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        // In small pieces: the silence of a client is measured for each.
        let n = self.to.write(&b[..b.len().min(64 * 1024)])?;
        self.sent += n as u64;
        if self.shown.elapsed() >= Duration::from_secs(15) && self.sent < self.size {
            self.shown = Instant::now();
            (self.tell)(self.sent);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Range {
    Part(u64, u64),
    /// Behind the end of the file.
    Outside,
    /// Not understood. The standard says: send everything then.
    Ignore,
}

/// `bytes=100-199`, `bytes=100-` or `bytes=-100`. Several parts are not
/// supported. The end is exclusive in the result.
/// https://www.rfc-editor.org/rfc/rfc9110#name-range-requests
fn parse_range(text: &str, size: u64) -> Range {
    let Some((a, b)) = text.strip_prefix("bytes=").and_then(|t| t.split_once('-')) else { return Range::Ignore };
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) if a > b => Range::Ignore,
        (Ok(a), _) if a >= size => Range::Outside,
        (Ok(a), Ok(b)) => Range::Part(a, size.min(b.saturating_add(1))),
        (Ok(a), Err(_)) if b.is_empty() => Range::Part(a, size),
        (Err(_), Ok(0)) if a.is_empty() => Range::Outside,
        (Err(_), Ok(n)) if a.is_empty() && size > 0 => Range::Part(size.saturating_sub(n), size),
        _ => Range::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        for (t, want) in [
            ("bytes=0-0", Range::Part(0, 1)),
            ("bytes=5-", Range::Part(5, 10)),
            ("bytes=5-99", Range::Part(5, 10)),
            ("bytes=-3", Range::Part(7, 10)),
            ("bytes=-99", Range::Part(0, 10)),
            ("bytes=10-", Range::Outside),
            ("bytes=-0", Range::Outside),
            ("bytes=6-5", Range::Ignore),
            ("bytes=1-2,4-5", Range::Ignore),
            ("lines=1-2", Range::Ignore),
            ("bytes=-", Range::Ignore),
        ] {
            assert_eq!(parse_range(t, 10), want, "{t}");
        }
    }
}
