//! One copy of the app at a time. The first copy listens on a local port (written beside the
//! settings); a second copy, started by a `lootden://` link or the Start menu, hands its link
//! (or "show") to the first and exits, as Electron's `second-instance` does for the TS app.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// What the running copy was asked to do.
pub type Message = String;

fn port_file(id: &str) -> Option<PathBuf> {
    super::token_file().map(|f| f.with_file_name(format!("{}.port", id.to_lowercase().replace(' ', "-"))))
}

/// Hands `message` to a copy that's already running. True when one took it (so this copy
/// should exit).
pub fn hand_over(id: &str, message: &str) -> bool {
    let Some(port) = port_file(id)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|p| p.trim().parse::<u16>().ok())
    else {
        return false;
    };
    let Ok(mut s) = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    // The running copy answers "ok", so a stale port that another program now uses doesn't count.
    if writeln!(s, "lootden {}", message.replace('\n', " ")).is_err() {
        return false;
    }
    let mut answer = String::new();
    BufReader::new(s).read_line(&mut answer).is_ok() && answer.trim() == "ok"
}

/// Listens for messages from later copies, handing each to `on_message` on a thread of its own.
pub fn listen(id: &str, on_message: impl Fn(Message) + Send + 'static) {
    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
        return;
    };
    let Ok(addr) = listener.local_addr() else { return };
    if let Some(f) = port_file(id) {
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, addr.port().to_string());
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let Some(msg) = line.trim().strip_prefix("lootden ") else {
                continue;
            };
            let mut w = &stream;
            let _ = writeln!(w, "ok");
            on_message(msg.to_string());
        }
    });
}
