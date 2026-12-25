//! The second process of the self-floor tests.

#![forbid(unsafe_code)]

use std::process::{Command, Output, Stdio};

/// Runs this binary's ignored `child_prints_the_sweep_digests` in a second process, with the
/// environment variable `env` set, while `here` runs in this one, and returns both results.
///
/// The child starts first, so the two processes render at the same time: two, never more. A thread
/// collects the child's output, so a full pipe never holds the child up, and the scope waits for
/// the child even when `here` panics.
pub fn beside_the_child<T>(env: &str, here: impl FnOnce() -> T) -> (T, Output) {
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["child_prints_the_sweep_digests", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(env, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::scope(|scope| {
        let output = scope.spawn(move || child.wait_with_output());
        let here = here();
        (here, output.join().unwrap().unwrap())
    })
}
