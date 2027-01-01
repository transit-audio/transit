//! A private X server for tests that must own their display (#697).
//!
//! A test on a shared display meets the display's other clients: a window manager configures the
//! test's top-levels on its own schedule, and one still handling a closed client's window acts on a
//! test window that was given the same id (E74). [`PrivateXvfb`] starts an `Xvfb` that only the
//! test talks to: no window manager and no other client, so every configure is the test's own.
//!
//! The server's display name is its own too. A client asks for a display by name and tries the
//! abstract socket of that name before the socket file, so a private server on the abstract socket
//! of display 0 takes every client that asks for `:0` away from a desktop's server that listens on
//! the socket file alone (`WSLg`'s), and drops them when its test ends. [`PrivateXvfb`] takes a
//! number no other server of the machine answers to, in either kind of socket.
//!
//! Shared by transit-rt's `editor_x11` runner and transit-clap-host's XEmbed end-to-end test.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};

/// Where the X servers of a machine keep their socket files, `X<display number>` each.
const SOCKET_DIR: &str = "/tmp/.X11-unix";

/// The display numbers a private server tries, in order.
const NUMBERS: std::ops::Range<u32> = 0..256;

/// The display numbers no server has a socket file for in `socket_dir`, in order. A server that
/// listens on an abstract socket only (another private one) is found by starting on its number:
/// the new server cannot listen there and leaves.
fn unnamed_displays(socket_dir: &Path) -> impl Iterator<Item = u32> + '_ {
    NUMBERS.filter(move |n| socket_dir.join(format!("X{n}")).symlink_metadata().is_err())
}

/// Whether a failure to start `Xvfb` means that it is not installed: the program was not found.
/// Any other failure (no permission, no process or descriptor left) is the machine's, and a test
/// that took it for a missing `Xvfb` would run nothing and pass.
fn not_installed(failure: std::io::ErrorKind) -> bool {
    failure == std::io::ErrorKind::NotFound
}

/// A running private `Xvfb`, killed and reaped on drop.
#[derive(Debug)]
pub struct PrivateXvfb {
    child: Child,
    display: String,
}

impl PrivateXvfb {
    /// Starts a private `Xvfb`; `None` when `Xvfb` is not installed. It listens on the abstract
    /// socket only (`-nolisten unix`: `WSLg` mounts `/tmp/.X11-unix` read-only) and runs with
    /// `-noreset` (E68: by default it resets when its last client leaves, dropping the connections
    /// that arrive meanwhile). Its display number is the first that no other server answers to:
    /// none has a socket file for it, and its abstract socket was free (this server got it). Left
    /// to choose (`-displayfd` without a number), a server that makes no socket file takes the
    /// number of a server that has nothing else. Panics when `Xvfb` is there and does not start,
    /// and when no number gives a server.
    pub fn start() -> Option<PrivateXvfb> {
        for number in unnamed_displays(Path::new(SOCKET_DIR)) {
            let display = format!(":{number}");
            let started = Command::new("Xvfb")
                .arg(&display)
                .args(["-displayfd", "1", "-nolisten", "tcp", "-nolisten", "unix", "-noreset", "-screen", "0", "1280x1024x24"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let mut child = match started {
                Ok(child) => child,
                Err(e) if not_installed(e.kind()) => return None,
                Err(e) => panic!("Xvfb did not start: {e}"),
            };
            // The server writes its number once it listens. One that cannot listen (another server
            // has the abstract socket) writes nothing and exits.
            let mut line = String::new();
            let read = child.stdout.take().map(|out| BufReader::new(out).read_line(&mut line));
            if matches!(read, Some(Ok(_))) && line.trim() == number.to_string() {
                return Some(PrivateXvfb { child, display });
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        panic!("Xvfb took none of the displays {NUMBERS:?}");
    }

    /// The display name for `DISPLAY`, for example `:99`.
    pub fn display(&self) -> &str {
        &self.display
    }

    /// Runs the current executable again with `args` on this display, with `marker` set to `1` so
    /// the run knows it is the one on the private server, and without `WAYLAND_DISPLAY`. Its output
    /// goes straight to this process's stdout and stderr.
    pub fn rerun_current_exe(&self, args: &[String], marker: &str) -> ExitStatus {
        self.current_exe_again(args, marker).status().unwrap_or_else(|e| panic!("the test executable did not start again: {e}"))
    }

    /// [`PrivateXvfb::rerun_current_exe`] that hands the run's output back, for a caller that reads
    /// what the run did (how many tests it ran) and prints it where its own test's output goes.
    pub fn rerun_current_exe_for_output(&self, args: &[String], marker: &str) -> Output {
        self.current_exe_again(args, marker).output().unwrap_or_else(|e| panic!("the test executable did not start again: {e}"))
    }

    fn current_exe_again(&self, args: &[String], marker: &str) -> Command {
        let exe = std::env::current_exe().unwrap_or_else(|e| panic!("the current test executable: {e}"));
        let mut again = Command::new(exe);
        again.args(args).env("DISPLAY", &self.display).env(marker, "1").env_remove("WAYLAND_DISPLAY");
        again
    }
}

impl Drop for PrivateXvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A display that has a socket file is another server's, whatever listens on the abstract
    /// socket of its number: the private server starts on none of them.
    #[test]
    fn a_display_with_a_socket_file_is_never_the_private_one() {
        let dir = crate::TestDir::created("xvfb-names");
        for taken in ["X0", "X2", "X3"] {
            std::fs::write(dir.join(taken), b"").expect("a file in the scratch folder");
        }
        assert_eq!(unnamed_displays(&dir).take(4).collect::<Vec<_>>(), [1, 4, 5, 6]);
        assert_eq!(unnamed_displays(&dir.join("absent")).next(), Some(0), "without socket files no number is another's");
    }

    /// Only a program that was not found is a missing `Xvfb`; every other failure to start it
    /// fails the test that asked for the server.
    #[test]
    fn only_a_program_that_was_not_found_is_a_missing_xvfb() {
        use std::io::ErrorKind;
        assert!(not_installed(ErrorKind::NotFound));
        for other in [ErrorKind::PermissionDenied, ErrorKind::WouldBlock, ErrorKind::OutOfMemory, ErrorKind::Other] {
            assert!(!not_installed(other), "{other:?}");
        }
        // What the system reports for a process limit (EAGAIN) and a full descriptor table (EMFILE).
        for errno in [11, 24] {
            assert!(!not_installed(std::io::Error::from_raw_os_error(errno).kind()), "errno {errno}");
        }
    }
}
