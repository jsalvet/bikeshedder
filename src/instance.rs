//! One window per review: a later `bs` for the same one asks the first to come to the front.

pub use channel::{Listener, focus, is_open};
use std::path::PathBuf;

/// Where the window for the review `key` can be reached.
pub fn address(key: &str) -> PathBuf {
    let extension = if cfg!(unix) { "sock" } else { "port" };
    crate::util::data_dir()
        .join("sockets")
        .join(format!("{}.{extension}", crate::util::short_hash(key)))
}

#[cfg(unix)]
mod channel {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    pub struct Listener(UnixListener);

    /// Whether a window listens at `address`; if so, it comes to the front.
    pub fn focus(address: &Path) -> bool {
        UnixStream::connect(address)
            .map(|mut s| s.write_all(b"focus\n"))
            .is_ok()
    }

    /// Whether a window listens at `address`. It stays where it is.
    pub fn is_open(address: &Path) -> bool {
        UnixStream::connect(address)
            .map(|mut s| s.write_all(b"ping\n"))
            .is_ok()
    }

    impl Listener {
        pub fn bind(address: &Path) -> std::io::Result<Self> {
            let _ = std::fs::remove_file(address);
            UnixListener::bind(address).map(Self)
        }

        /// Calls `on_focus` for every request, for as long as the app runs.
        pub fn listen(self, on_focus: impl Fn()) {
            for stream in self.0.incoming().flatten() {
                let mut asked = String::new();
                let _ = BufReader::new(stream).read_line(&mut asked);
                if asked != "ping\n" {
                    on_focus();
                }
            }
        }
    }
}

#[cfg(not(unix))]
use loopback as channel;

/// The standard library has no Unix sockets on Windows: a local port, noted in a file. A token
/// tells the window from another program that got the port after a crash.
#[cfg(any(not(unix), test))]
mod loopback {
    use std::hash::{BuildHasher, Hasher};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::Path;
    use std::time::Duration;

    const TIMEOUT: Duration = Duration::from_secs(1);
    const ANSWER: &str = "ok";
    /// After the token, if the window should stay where it is.
    const PING: &str = " ping";

    pub struct Listener {
        listener: TcpListener,
        token: String,
    }

    /// Whether a window listens at `address`; if so, it comes to the front.
    pub fn focus(address: &Path) -> bool {
        ask(address, "")
    }

    /// Whether a window listens at `address`. It stays where it is.
    pub fn is_open(address: &Path) -> bool {
        ask(address, PING)
    }

    fn ask(address: &Path, what: &str) -> bool {
        let Ok(text) = std::fs::read_to_string(address) else {
            return false;
        };
        let Some((port, token)) = text.split_once(' ') else {
            return false;
        };
        let Ok(port) = port.parse::<u16>() else {
            return false;
        };
        let ask = || {
            let mut stream = TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                TIMEOUT,
            )?;
            writeln!(stream, "{token}{what}")?;
            read_line(&stream)
        };
        ask().is_ok_and(|answer| answer == ANSWER)
    }

    fn read_line(stream: &TcpStream) -> std::io::Result<String> {
        stream.set_read_timeout(Some(TIMEOUT))?;
        let mut line = String::new();
        BufReader::new(stream.take(100)).read_line(&mut line)?;
        Ok(line.trim_end().to_string())
    }

    impl Listener {
        pub fn bind(address: &Path) -> std::io::Result<Self> {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let token = format!(
                "{:016x}",
                std::hash::RandomState::new().build_hasher().finish()
            );
            std::fs::write(
                address,
                format!("{} {token}", listener.local_addr()?.port()),
            )?;
            Ok(Self { listener, token })
        }

        /// Calls `on_focus` for every request, for as long as the app runs.
        pub fn listen(self, on_focus: impl Fn()) {
            for mut stream in self.listener.incoming().flatten() {
                let Ok(asked) = read_line(&stream) else {
                    continue;
                };
                let token = asked.strip_suffix(PING);
                if token.unwrap_or(&asked) == self.token {
                    let _ = writeln!(stream, "{ANSWER}");
                    if token.is_none() {
                        on_focus();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn a_later_run_reaches_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let address = dir.path().join("a");
        assert!(!focus(&address), "nothing there yet");
        let listener = Listener::bind(&address).unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || listener.listen(|| tx.send(()).unwrap()));
        assert!(focus(&address));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_port_someone_else_got_is_not_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let (address, stale) = (dir.path().join("a"), dir.path().join("stale"));
        let listener = loopback::Listener::bind(&address).unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || listener.listen(|| tx.send(()).unwrap()));
        let port = std::fs::read_to_string(&address)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .to_string();
        std::fs::write(&stale, format!("{port} 0")).unwrap();
        assert!(!loopback::focus(&stale));
        assert!(rx.try_recv().is_err());
        assert!(loopback::focus(&address));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn looking_whether_it_is_open_leaves_the_window_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        assert!(!is_open(&a) && !loopback::is_open(&b));
        let (tx, rx) = channel();
        let (listener, sent) = (Listener::bind(&a).unwrap(), tx.clone());
        std::thread::spawn(move || listener.listen(|| sent.send("a").unwrap()));
        let listener = loopback::Listener::bind(&b).unwrap();
        std::thread::spawn(move || listener.listen(|| tx.send("b").unwrap()));
        assert!(is_open(&a) && loopback::is_open(&b));
        // Requests are handled in order, so these would be the second ones.
        assert!(focus(&a));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        assert!(loopback::focus(&b));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "b");
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    }
}
