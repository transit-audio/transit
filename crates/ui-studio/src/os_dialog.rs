//! The one way the studio asks the OS a blocking question (#817): a file picker or a yes/no box.
//!
//! The app's `Services` closures block the UI thread until the dialog is answered, while the MIDI
//! worker keeps stamping what is played. Every call goes through here (a structural test fails on
//! any other), so the dialog can hold step entry like an in-app modal does.

use crate::StudioApp;

impl StudioApp {
    /// Runs one blocking service call as a modal: every held step control is let go before it,
    /// and what was played up to the moment it was answered never reaches the clip (the held-keys
    /// display still sees it, so no accent sticks).
    fn os_dialog<R>(&mut self, call: impl FnOnce(&crate::Services) -> R) -> R {
        self.step_let_go();
        let answer = call(&self.services);
        self.keys.os_dialog_until = Some(self.step_stamp());
        answer
    }

    /// Pick a file to open for `purpose`, starting in `start` when there is one; `None` when there
    /// is no picker or it was canceled.
    pub(crate) fn os_pick_open(&mut self, purpose: &str, start: Option<&std::path::Path>) -> Option<String> {
        self.os_dialog(|s| s.pick_open.as_ref().and_then(|pick| pick(purpose, start)))
    }

    /// Pick a file to save, from a default file name or full path; `None` when there is no picker
    /// or it was canceled.
    pub(crate) fn os_pick_save(&mut self, default: &str) -> Option<String> {
        self.os_dialog(|s| s.pick_save.as_ref().and_then(|pick| pick(default)))
    }

    /// Ask a yes/no question; `None` when the app has no way to ask.
    pub(crate) fn os_confirm(&mut self, question: &str) -> Option<bool> {
        self.os_dialog(|s| s.confirm.as_ref().map(|ask| ask(question)))
    }
}

#[cfg(test)]
mod tests {
    /// Every blocking service call goes through this file (#817), and the OS dialogs themselves
    /// (`rfd`) live only in the app's services and its start-up and shutdown messages, where no
    /// step entry exists. A new call site fails here until it is routed.
    #[test]
    fn no_blocking_service_call_or_os_dialog_exists_outside_the_wrapper() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let path = e.unwrap().path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|n| n == "target") {
                        continue;
                    }
                    walk(&path, out);
                } else if path.extension().is_some_and(|x| x == "rs") {
                    out.push(path);
                }
            }
        }
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut src = Vec::new();
        walk(&manifest.join("src"), &mut src);
        let mut stray = Vec::new();
        for path in src {
            let rel = path.strip_prefix(manifest).unwrap().to_string_lossy().replace('\\', "/");
            if rel.contains("tests") || rel.ends_with("src/os_dialog.rs") {
                continue;
            }
            // Whitespace-free, so a call split over lines is still one call.
            let code: String = std::fs::read_to_string(&path).unwrap().chars().filter(|c| !c.is_whitespace()).collect();
            for field in ["services.pick_open", "services.pick_save", "services.confirm"] {
                for (at, _) in code.match_indices(field) {
                    let after = &code[at + field.len()..];
                    // Presence checks and a test double's assignment are not calls.
                    if !(after.starts_with(".is_some()") || after.starts_with(".is_none()") || (after.starts_with('=') && !after.starts_with("=="))) {
                        stray.push(format!("{rel}: {field}{}", &after[..after.len().min(12)]));
                    }
                }
            }
        }
        assert!(stray.is_empty(), "a blocking service call outside os_dialog.rs: {stray:#?}");
        // No `rfd` in any library crate; in the app only where nothing of step entry exists.
        let root = manifest.join("../..");
        let mut files = Vec::new();
        walk(&root.join("crates"), &mut files);
        walk(&root.join("apps"), &mut files);
        let mut found = Vec::new();
        for path in files {
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let code = std::fs::read_to_string(&path).unwrap();
            if code.contains("rfd::") && !rel.ends_with("os_dialog.rs") {
                found.push(rel);
            }
        }
        found.sort();
        // main.rs: the three services; graphics_fallback.rs: before the app has a window;
        // shutdown.rs: after the app has closed. This file's own test text names `rfd::` too.
        let want = ["apps/transit/src/graphics_fallback.rs", "apps/transit/src/main.rs", "apps/transit/src/shutdown.rs"];
        assert_eq!(found, want, "an OS dialog outside the app's services: route it through the studio's os_dialog wrapper");
    }
}
