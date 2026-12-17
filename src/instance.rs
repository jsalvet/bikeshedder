//! One window per review: a later `bs` for the same one asks the first to come to the front.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// Where the window for the review `key` can be reached.
pub fn address(key: &str) -> PathBuf {
    crate::util::data_dir()
        .join("sockets")
        .join(format!("{}.sock", crate::util::short_hash(key)))
}

/// Whether a window listens at `address`; if so, it comes to the front.
pub fn focus(address: &Path) -> bool {
    UnixStream::connect(address)
        .map(|mut s| s.write_all(b"focus\n"))
        .is_ok()
}

pub struct Listener(UnixListener);

impl Listener {
    pub fn bind(address: &Path) -> std::io::Result<Self> {
        let _ = std::fs::remove_file(address);
        if let Some(dir) = address.parent() {
            std::fs::create_dir_all(dir)?;
        }
        UnixListener::bind(address).map(Self)
    }

    /// Calls `on_focus` for every request, for as long as the app runs.
    pub fn listen(self, on_focus: impl Fn()) {
        for stream in self.0.incoming().flatten() {
            let _ = BufReader::new(stream).read_line(&mut String::new());
            on_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_run_reaches_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let address = dir.path().join("sockets/a");
        assert!(!focus(&address), "nothing there yet");
        let listener = Listener::bind(&address).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || listener.listen(|| tx.send(()).unwrap()));
        assert!(focus(&address));
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    }
}
