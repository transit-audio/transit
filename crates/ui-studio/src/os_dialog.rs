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
            for name in ["pick_open", "pick_save"] {
                // Any mention (a destructure, an alias, a helper on `Services`) must be the
                // `services.` form checked below, or a declaration in lib.rs.
                if !rel.ends_with("src/lib.rs") {
                    let all = code.matches(name).count() - code.matches(&format!("os_{name}")).count();
                    let ok = code.matches(&format!("services.{name}")).count();
                    if all != ok {
                        stray.push(format!("{rel}: `{name}` used other than as services.{name}"));
                    }
                }
            }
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
        // No `rfd` in any library crate; in the app only where nothing of step entry exists, and
        // a use added to a file that already has some changes its count.
        let root = manifest.join("../..");
        let mut files = Vec::new();
        walk(&root.join("crates"), &mut files);
        walk(&root.join("apps"), &mut files);
        let mut found = std::collections::BTreeMap::new();
        for path in files {
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let code = std::fs::read_to_string(&path).unwrap();
            if rel.ends_with("crates/ui-studio/src/os_dialog.rs") {
                continue;
            }
            // Real uses only: a path (`rfd::`), an import (`use rfd`) or `extern crate rfd`, not the
            // three letters inside another word. A comment that writes `rfd::` still counts, and a
            // use through a renamed dependency (`package = "rfd"`) is missed (the manifest check
            // below sees that rename only as a line starting with `rfd`).
            let uses = code.matches("rfd::").count() + code.matches("use rfd").count() + code.matches("extern crate rfd").count();
            if uses > 0 {
                found.insert(rel.clone(), uses);
            }
            if !rel.contains("tests") {
                for native in [
                    "MessageBoxW",
                    "MessageBoxA",
                    "GetOpenFileName",
                    "GetSaveFileName",
                    "IFileDialog",
                    "NSAlert",
                    "NSOpenPanel",
                    "NSSavePanel",
                    "zenity",
                    "kdialog",
                ] {
                    assert!(!code.contains(native), "{rel}: a native dialog API ({native}) outside the wrapper's reach");
                }
            }
        }
        // main.rs: the three services (ten uses) and `say`, the message box of a console-less
        // `--report` or `--version` (one); graphics_fallback.rs: before the app has a window;
        // shutdown.rs: after the app has closed. A `use rfd as ...` alias counts here (`use rfd`).
        let want: std::collections::BTreeMap<String, usize> =
            [("apps/transit/src/graphics_fallback.rs", 2), ("apps/transit/src/main.rs", 11), ("apps/transit/src/shutdown.rs", 3)]
                .into_iter()
                .map(|(f, n)| (f.to_string(), n))
                .collect();
        assert_eq!(
            found, want,
            "the count of `rfd` uses changed in a file. If the new mention is an OS dialog the studio can reach, route it through the wrapper in os_dialog.rs; if it is not a dialog (a comment that writes `rfd::`, a start-up or shutdown message with no step entry behind it), update the expected count in this test"
        );
        // Another dialog crate, or `rfd` in another crate's manifest, is a new dialog source.
        let mut manifests = Vec::new();
        for dir in [root.join("crates"), root.join("apps")] {
            for e in std::fs::read_dir(dir).unwrap() {
                let m = e.unwrap().path().join("Cargo.toml");
                if m.is_file() {
                    manifests.push(m);
                }
            }
        }
        manifests.push(root.join("Cargo.toml"));
        for m in manifests {
            let rel = m.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let text = std::fs::read_to_string(&m).unwrap();
            for other in ["native-dialog", "native_dialog", "tinyfiledialogs", "nfd", "nfd2", "msgbox", "tfd", "message-box", "dialoguer"] {
                assert!(!text.lines().any(|l| l.trim_start().starts_with(other)), "{rel}: dialog crate {other}");
            }
            let has_rfd = text.lines().any(|l| l.trim_start().starts_with("rfd"));
            assert_eq!(
                has_rfd,
                rel == "apps/transit/Cargo.toml" || rel == "Cargo.toml",
                "{rel}: rfd belongs to the app and the workspace table only"
            );
        }
    }
}
