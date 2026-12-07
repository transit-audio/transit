//! Settings folders. Adapted from `apps/soundcraft/src/config.rs` at `transit` 2af868e (file last
//! changed 0434bb1): our own folder for `ui.json`, `Autosave/`, `logs/` and the plug-in scan cache
//! (`TRANSIT_CONFIG_DIR`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
enum Platform {
    Mac,
    Windows,
    Other,
}

fn platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Mac
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Other
    }
}

/// A nonempty `$<var>` is the complete directory; an explicitly empty one disables it.
fn dir_with(platform: Platform, var: &str, app: (&str, &str), env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(dir) = env(var) {
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
    let (title, lower) = app;
    match platform {
        Platform::Mac => env("HOME").map(|h| PathBuf::from(h).join("Library/Application Support").join(title)),
        Platform::Windows => env("APPDATA").map(|a| PathBuf::from(a).join(title)),
        Platform::Other => {
            env("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|c| c.join(lower))
        }
    }
}

/// transit's settings folder (`TRANSIT_CONFIG_DIR` overrides).
pub fn config_dir() -> Option<PathBuf> {
    dir_with(platform(), "TRANSIT_CONFIG_DIR", ("transit", "transit"), |n| std::env::var_os(n))
}

/// The folder used before the product was named transit. `None` when `TRANSIT_CONFIG_DIR` is set:
/// an explicit folder is never migrated into.
pub fn legacy_config_dir() -> Option<PathBuf> {
    legacy_dir_with(platform(), |n| std::env::var_os(n))
}

fn legacy_dir_with(platform: Platform, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if env("TRANSIT_CONFIG_DIR").is_some() {
        return None;
    }
    dir_with(platform, "TRANSIT_CONFIG_DIR", ("transitDAW", "transitdaw"), env)
}

/// What the one-time settings-folder migration did.
#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    /// Nothing to do: the new folder exists, or there is no old one.
    None,
    /// The old folder was renamed to the new one.
    Moved,
    /// The rename failed; the files were copied and the old folder was left in place.
    Copied,
    /// Neither the rename nor the copy worked.
    Failed(String),
}

/// One-time migration: when `new` does not exist and `old` does, rename `old` to `new`. If the
/// rename fails (another device, permissions), copy the files and leave `old`. `old` is never
/// deleted.
pub fn migrate_legacy_dir(new: &Path, old: &Path) -> Migration {
    if new.exists() || !old.is_dir() {
        return Migration::None;
    }
    if std::fs::rename(old, new).is_ok() {
        return Migration::Moved;
    }
    match copy_dir(old, new) {
        Ok(()) => Migration::Copied,
        Err(error) => Migration::Failed(error.to_string()),
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Run the migration for the real folders and log one line.
pub fn migrate_legacy_config() {
    let (Some(new), Some(old)) = (config_dir(), legacy_config_dir()) else { return };
    match migrate_legacy_dir(&new, &old) {
        Migration::None => {}
        Migration::Moved => log::info!("settings folder moved from {} to {}", old.display(), new.display()),
        Migration::Copied => log::info!("settings folder copied from {} to {} (the old folder was left in place)", old.display(), new.display()),
        Migration::Failed(error) => log::warn!("settings folder could not be moved or copied from {} to {}: {error}", old.display(), new.display()),
    }
}

/// Where the plug-in scan cache (`plugins-clap.json`, `plugins-vst3.json`) lives: transit's own
/// settings folder. No other folder is read or written for it.
pub fn plugin_cache_dir() -> Option<PathBuf> {
    plugin_cache_dir_with(platform(), |n| std::env::var_os(n))
}

fn plugin_cache_dir_with(platform: Platform, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    dir_with(platform, "TRANSIT_CONFIG_DIR", ("transit", "transit"), env)
}

const MAX_UI_BYTES: u64 = 4 * 1024 * 1024;

/// Read bounded settings; `Ok(None)` when there are none yet.
pub fn load_ui(path: &Path) -> Result<Option<transit_ui_studio::UiState>, String> {
    read_ui(path)?.map(decode_ui).transpose()
}

fn read_ui(path: &Path) -> Result<Option<serde_json::Value>, String> {
    use std::io::Read as _;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Settings could not be read: {error}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_UI_BYTES + 1).read_to_end(&mut bytes).map_err(|error| format!("Settings could not be read: {error}"))?;
    if bytes.len() as u64 > MAX_UI_BYTES {
        return Err("Settings file exceeds the 4 MiB limit".into());
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|error| format!("Settings could not be restored: {error}"))
}

/// Recover independent preferences even if a newer version wrote an unsupported field value.
fn decode_ui(value: serde_json::Value) -> Result<transit_ui_studio::UiState, String> {
    let fields = value.as_object().ok_or("Settings must be a JSON object")?;
    let mut accepted = serde_json::Map::new();
    let mut ui = transit_ui_studio::UiState::default();
    let defaults = serde_json::to_value(&ui).map_err(|error| error.to_string())?;
    for (key, value) in fields {
        // Unknown fields stay in the raw file; do not repeatedly deserialize them. A known key the
        // default state omits (written only when it differs from its default) is not unknown.
        if defaults.get(key).is_none() && !transit_ui_studio::UiState::OMITTED_WHEN_DEFAULT.contains(&key.as_str()) {
            continue;
        }
        accepted.insert(key.clone(), value.clone());
        match serde_json::from_value(serde_json::Value::Object(accepted.clone())) {
            Ok(next) => ui = next,
            Err(error) => {
                accepted.remove(key);
                log::warn!("Settings field {key} could not be restored: {error}");
            }
        }
    }
    Ok(ui)
}

/// Keep unknown fields and unchanged raw values, including arrays from a newer version.
/// Only preferences actually changed by this version replace their saved representation.
///
/// A key the state writes only when set (`UiState::OMITTED_WHEN_DEFAULT`) is a subtree where a
/// missing known value means "at its default": inside it, a value this version read (it is in
/// `previous`) and no longer writes (it is not in `current`) is removed from the raw file at every
/// level, unknown fields stay, and an object the removal leaves empty goes too. Symmetrically, an
/// object this version writes again where it read nothing known (absent from `previous`) is merged
/// into the stored object as if it had read an empty one, so the unknown fields kept by an earlier
/// reset stay. Every other key writes all its known fields every time, so for them this rule never
/// applies.
fn merge_ui(raw: &mut serde_json::Value, previous: &serde_json::Value, current: &serde_json::Value) {
    merge_object(raw, previous, current, None);
}

/// [`merge_ui`] inside the top-level key `scope` (`None` at the top level).
fn merge_object(raw: &mut serde_json::Value, previous: &serde_json::Value, current: &serde_json::Value, scope: Option<&str>) {
    let nothing_known = serde_json::json!({});
    if let (Some(raw), Some(previous), Some(current)) = (raw.as_object_mut(), previous.as_object(), current.as_object()) {
        for (key, value) in current {
            let scope = scope.unwrap_or(key);
            if previous.get(key) == Some(value) && raw.contains_key(key) {
                continue;
            }
            // Inside an omitted-when-default subtree, a value absent from `previous` was at its
            // default: this version read nothing known there.
            let read = previous.get(key).or_else(|| transit_ui_studio::UiState::OMITTED_WHEN_DEFAULT.contains(&scope).then_some(&nothing_known));
            if let (Some(raw), Some(previous)) = (raw.get_mut(key), read) {
                if raw.is_object() && previous.is_object() && value.is_object() {
                    merge_object(raw, previous, value, Some(scope));
                } else {
                    *raw = merge_entries(raw, previous, value, key, scope);
                }
            } else {
                raw.insert(key.clone(), value.clone());
            }
        }
        for (key, old) in previous {
            let scope = scope.unwrap_or(key);
            if current.contains_key(key) || !transit_ui_studio::UiState::OMITTED_WHEN_DEFAULT.contains(&scope) {
                continue;
            }
            // A known value back at its default: remove it, keeping what this version does not know.
            let emptied = match raw.get_mut(key) {
                Some(stored) if stored.is_object() && old.is_object() => {
                    merge_object(stored, old, &serde_json::json!({}), Some(scope));
                    stored.as_object().is_some_and(serde_json::Map::is_empty)
                }
                Some(_) => true,
                None => false,
            };
            if emptied {
                raw.remove(key);
            }
        }
    }
}

/// The fields that identify an entry of the list `key` (inside the top-level key `scope`) across
/// saves; a `/` names a field of a nested object. Empty: the list is replaced as a whole.
fn entry_identity(scope: &str, key: &str) -> &'static [&'static str] {
    match (scope, key) {
        (_, "recent_files") => &["path"],
        (_, "io_maps" | "input_maps") => &["system", "device"],
        (_, "paths") => &["name", "direction"],
        (_, "hardware_latency") => &["send", "ret", "rate"],
        ("midi_sync", "inputs" | "outputs") => &["port/backend", "port/name", "port/ordinal", "port/id"],
        _ => &[],
    }
}

/// The value an entry of the list `key` (inside `scope`) is read with when its stored form omits
/// the identity field `field`: the type's serde default, so a stored entry and the entry this
/// version writes for it compare as the same entry. `None`: an omitted field matches nothing.
fn identity_default(scope: &str, key: &str, field: &str) -> Option<serde_json::Value> {
    match (scope, key, field) {
        // `SyncPort` defaults every field (ADR 0043 amendment 2026-12-06, installment 1b ruling 7).
        ("midi_sync", "inputs" | "outputs", "port/ordinal") => Some(0.into()),
        ("midi_sync", "inputs" | "outputs", "port/backend" | "port/name" | "port/id") => Some("".into()),
        _ => None,
    }
}

/// Preserve extra fields on retained entries of the list `key` even when it is reordered or
/// extended.
fn merge_entries(raw: &serde_json::Value, previous: &serde_json::Value, current: &serde_json::Value, key: &str, scope: &str) -> serde_json::Value {
    let (Some(raw), Some(previous), Some(current_entries)) = (raw.as_array(), previous.as_array(), current.as_array()) else {
        return current.clone();
    };
    let identity = entry_identity(scope, key);
    if identity.is_empty() {
        return current.clone();
    }
    let field = |value: &'_ serde_json::Value, name: &str| -> Option<serde_json::Value> {
        let stored = if name.contains('/') { value.pointer(&format!("/{name}")).cloned() } else { value.get(name).cloned() };
        stored.or_else(|| identity_default(scope, key, name))
    };
    let same = |entry: &serde_json::Value, other: &serde_json::Value| {
        identity.iter().all(|key| {
            let own = field(entry, key);
            own.is_some() && own == field(other, key)
        })
    };
    serde_json::Value::Array(
        current_entries
            .iter()
            .enumerate()
            .map(|(at, entry)| {
                // Entries sharing one identity (a hand-edited list naming one item twice) pair in
                // order: the second such entry keeps the second stored entry's unknown fields.
                let nth = current_entries.iter().take(at).filter(|other| same(entry, other)).count();
                let stored = |list: &[serde_json::Value]| list.iter().filter(|other| same(entry, other)).nth(nth).cloned();
                if let (Some(raw), Some(previous)) = (stored(raw), stored(previous)) {
                    let mut kept = raw;
                    merge_object(&mut kept, &previous, entry, Some(scope));
                    kept
                } else {
                    entry.clone()
                }
            })
            .collect(),
    )
}

/// An omitted-when-default key whose stored value this version could not read is absent from
/// `previous`, so the merge cannot tell its known fields from unknown ones and may keep a value
/// that still fails to load. When the merged key would not load back as the state being saved, it
/// is written from that state alone, so a save always reloads as what was saved.
fn write_unreadable_back(raw: &mut serde_json::Value, current: &serde_json::Value) -> Result<(), String> {
    let loaded = serde_json::to_value(decode_ui(raw.clone())?).map_err(|error| error.to_string())?;
    let Some(fields) = raw.as_object_mut() else { return Ok(()) };
    for key in transit_ui_studio::UiState::OMITTED_WHEN_DEFAULT {
        if loaded.get(key) == current.get(key) {
            continue;
        }
        match current.get(key) {
            Some(value) => fields.insert((*key).to_owned(), value.clone()),
            None => fields.remove(*key),
        };
    }
    Ok(())
}

/// Write settings atomically (temporary file, then rename). Unreadable files are left intact.
pub fn save_ui(path: &Path, ui: &transit_ui_studio::UiState) -> Result<(), String> {
    use std::io::Write as _;
    let mut saved = ui.clone();
    saved.plugin_windows.clear();
    let mut raw = read_ui(path)?.unwrap_or_else(|| serde_json::json!({}));
    let previous = serde_json::to_value(decode_ui(raw.clone())?).map_err(|error| error.to_string())?;
    let current = serde_json::to_value(saved).map_err(|error| error.to_string())?;
    let original = raw.clone();
    merge_ui(&mut raw, &previous, &current);
    write_unreadable_back(&mut raw, &current)?;
    // ADR 0044 retires this known preference; preserve unknown future fields.
    if let Some(fields) = raw.as_object_mut() {
        fields.remove("track_height");
    }
    if raw == original {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&raw).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_UI_BYTES {
        return Err("Settings file exceeds the 4 MiB limit".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|error| error.to_string())?.as_nanos();
    let temporary = path.with_extension(format!("json.{}.{nonce}.tmp", std::process::id()));
    let mut file =
        std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|error| format!("Settings could not be saved: {error}"))?;
    let written = (|| -> std::io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(|error| format!("Settings could not be saved: {error}"))
}

/// Owns only a fresh temporary directory, never an earlier run's recovery files.
pub struct TemporaryAutosave(PathBuf);

impl TemporaryAutosave {
    pub fn new() -> std::io::Result<Self> {
        // The clock alone is not unique: threads of one process can read the same tick (coarse on Windows).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(std::io::Error::other)?.as_nanos();
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("transit-test-{}-{nonce}-{serial}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TemporaryAutosave {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            log::warn!("Temporary autosave folder could not be removed: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plugin_cache_lives_in_transits_own_folder() {
        let env = |n: &str| match n {
            "APPDATA" => Some(OsString::from("C:/Users/x/AppData/Roaming")),
            _ => None,
        };
        assert_eq!(plugin_cache_dir_with(Platform::Windows, env), Some(PathBuf::from("C:/Users/x/AppData/Roaming/transit")));
        let xdg = |n: &str| (n == "HOME").then(|| OsString::from("/home/x"));
        assert_eq!(plugin_cache_dir_with(Platform::Other, xdg), Some(PathBuf::from("/home/x/.config/transit")));
        let over = |n: &str| (n == "TRANSIT_CONFIG_DIR").then(|| OsString::from("D:/x"));
        assert_eq!(plugin_cache_dir_with(Platform::Windows, over), Some(PathBuf::from("D:/x")));
        let empty = |n: &str| (n == "TRANSIT_CONFIG_DIR").then(OsString::new);
        assert_eq!(plugin_cache_dir_with(Platform::Other, empty), None);
    }

    /// The inherited app's settings folder is gone from the code: nothing in the app or the plug-in
    /// scan bootstrap names it, so nothing can read, write or create it.
    #[test]
    fn no_code_path_names_the_inherited_settings_folder() {
        // Built at run time so this file does not match itself.
        let banned = [["SOUNDCRAFT", "_CONFIG_DIR"].concat(), ["soundcraft", "_dir"].concat(), ["\"Sound", "Craft\""].concat()];
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dirs = [root.join("src"), root.join("../../crates/ui-studio/src")];
        let mut stack: Vec<PathBuf> = dirs.to_vec();
        let mut scanned = 0;
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for word in &banned {
                    assert!(!text.contains(word.as_str()), "{} names {word}", path.display());
                }
                scanned += 1;
            }
        }
        assert!(scanned > 20, "the scan found the sources ({scanned} files)");
    }

    fn temp_root(name: &str) -> transit_test_support::TestDir {
        let root = transit_test_support::TestDir::new(&format!("migrate-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn legacy_folder_is_the_old_name_and_never_used_with_an_override() {
        let env = |n: &str| match n {
            "APPDATA" => Some(OsString::from("C:/Users/x/AppData/Roaming")),
            _ => None,
        };
        assert_eq!(legacy_dir_with(Platform::Windows, env), Some(PathBuf::from("C:/Users/x/AppData/Roaming/transitDAW")));
        let over = |n: &str| (n == "TRANSIT_CONFIG_DIR").then(|| OsString::from("D:/x"));
        assert_eq!(legacy_dir_with(Platform::Windows, over), None);
    }

    #[test]
    fn migration_moves_the_old_folder_when_the_new_one_is_absent() {
        let root = temp_root("move");
        let (old, new) = (root.join("transitDAW"), root.join("transit"));
        std::fs::create_dir_all(old.join("Autosave")).unwrap();
        std::fs::write(old.join("ui.json"), b"{}").unwrap();
        std::fs::write(old.join("Autosave/a.transit"), b"a").unwrap();
        assert_eq!(migrate_legacy_dir(&new, &old), Migration::Moved);
        assert!(new.join("ui.json").is_file() && new.join("Autosave/a.transit").is_file());
        assert!(!old.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migration_leaves_both_folders_alone_when_the_new_one_exists() {
        let root = temp_root("both");
        let (old, new) = (root.join("transitDAW"), root.join("transit"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("ui.json"), b"old").unwrap();
        std::fs::write(new.join("ui.json"), b"new").unwrap();
        assert_eq!(migrate_legacy_dir(&new, &old), Migration::None);
        assert_eq!(std::fs::read(old.join("ui.json")).unwrap(), b"old");
        assert_eq!(std::fs::read(new.join("ui.json")).unwrap(), b"new");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migration_with_neither_folder_is_a_fresh_start() {
        let root = temp_root("neither");
        let (old, new) = (root.join("transitDAW"), root.join("transit"));
        assert_eq!(migrate_legacy_dir(&new, &old), Migration::None);
        assert!(!old.exists() && !new.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_fallback_copies_the_tree_and_keeps_the_old_folder() {
        let root = temp_root("copy");
        let (old, new) = (root.join("transitDAW"), root.join("transit"));
        std::fs::create_dir_all(old.join("logs")).unwrap();
        std::fs::write(old.join("ui.json"), b"{}").unwrap();
        std::fs::write(old.join("logs/x.log"), b"l").unwrap();
        copy_dir(&old, &new).unwrap();
        assert!(new.join("ui.json").is_file() && new.join("logs/x.log").is_file());
        assert!(old.join("ui.json").is_file(), "the old folder stays");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_io_map_round_trips_through_ui_json_and_old_files_load_without_it() {
        let dir = transit_test_support::TestDir::new("io-map");
        let path = dir.join("ui.json");
        let mut ui = transit_ui_studio::UiState::default();
        let mut map = transit_engine::model::IoMap::for_device("ASIO", "TASCAM Model 12", 12, 10);
        map.rename_path("Out 3-4", "Cue").unwrap();
        ui.io_maps.push(map.clone());
        save_ui(&path, &ui).unwrap();
        let back = load_ui(&path).unwrap().unwrap();
        assert_eq!(back.io_maps, [map]);
        assert_eq!((back.io_maps[0].inputs, back.io_maps[0].outputs), (12, 10), "the opened channel counts are stored inside");
        // A file written before the table existed.
        let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("io_maps");
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(load_ui(&path).unwrap().unwrap().io_maps.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Review of #431 slice C, must-fix 2: a hardware open clears a virtual input's baseline; the
    /// save must not bring the old one back through the merge that keeps fields a save leaves out.
    #[test]
    fn a_cleared_port_baseline_stays_cleared_through_the_settings_merge() {
        let dir = transit_test_support::TestDir::new("input-baseline");
        let path = dir.join("ui.json");
        let mut ui = transit_ui_studio::UiState::default();
        let mut record = transit_engine::model::InputMap { system: "JACK".into(), device: "Interface".into(), ..Default::default() };
        record.ports = vec!["monitor_FL".into(), "monitor_FR".into()];
        ui.input_maps.push(record.clone());
        save_ui(&path, &ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().input_maps[0].ports, record.ports);
        ui.input_maps[0].ports.clear();
        save_ui(&path, &ui).unwrap();
        assert!(load_ui(&path).unwrap().unwrap().input_maps[0].ports.is_empty(), "the cleared baseline is not revived");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recent_files_round_trip_through_ui_json_and_old_files_load_without_them() {
        let dir = transit_test_support::TestDir::new("recent-files");
        let path = dir.join("ui.json");
        let mut ui = transit_ui_studio::UiState::default();
        ui.remember_recent(Path::new("/music/a.transit"), 100);
        ui.remember_recent(Path::new("/music/b.transit"), 200);
        save_ui(&path, &ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().recent_files, ui.recent_files);
        let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("recent_files");
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(load_ui(&path).unwrap().unwrap().recent_files.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_last_session_folder_round_trips_through_ui_json_and_is_null_until_set() {
        let dir = transit_test_support::TestDir::new("last-session-dir");
        let path = dir.join("ui.json");
        // Unset by default: written as null, and a file written before the field loads as None (#385).
        save_ui(&path, &transit_ui_studio::UiState::default()).unwrap();
        let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(saved["last_session_dir"].is_null(), "an unset folder is null");
        assert_eq!(load_ui(&path).unwrap().unwrap().last_session_dir, None);
        saved.as_object_mut().unwrap().remove("last_session_dir");
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().last_session_dir, None, "an older file loads without it");
        // A set folder is written and read back (negative control: before the field was a known
        // key of the default state, the loader dropped it here).
        let ui = transit_ui_studio::UiState { last_session_dir: Some("/music/songs".into()), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["last_session_dir"], "/music/songs");
        assert_eq!(load_ui(&path).unwrap().unwrap().last_session_dir.as_deref(), Some(Path::new("/music/songs")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_round_trip() {
        let dir = transit_test_support::TestDir::new("ui-prefs");
        let path = dir.join("ui.json");
        let mut ui = transit_ui_studio::UiState { header_width: 260.0, ..Default::default() };
        ui.keys.velocity = 87;
        ui.plugin_windows.push((transit_engine::model::TrackId(1), 0));
        save_ui(&path, &ui).unwrap();
        let back = load_ui(&path).unwrap().unwrap();
        assert_eq!(back.header_width, 260.0);
        assert_eq!(back.keys.velocity, 87, "new-note velocity is saved in ui.json");
        assert!(back.plugin_windows.is_empty(), "open editors are not remembered");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod preference_regressions {
    use super::*;
    use serde_json::json;

    #[test]
    fn interface_zoom_survives_save_load_clamps_and_defaults_for_old_settings() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let ui = transit_ui_studio::UiState { ui_zoom: 1.75, ..Default::default() };
        save_ui(&path, &ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().ui_zoom, 1.75);
        for (value, expected) in [(0.1, 0.75), (8.0, 3.0)] {
            std::fs::write(&path, serde_json::to_vec(&json!({"ui_zoom": value})).unwrap()).unwrap();
            assert_eq!(load_ui(&path).unwrap().unwrap().ui_zoom, expected);
        }
        std::fs::write(&path, br#"{"appearance":"light"}"#).unwrap();
        let old = load_ui(&path).unwrap().unwrap();
        assert_eq!(old.ui_zoom, 1.0);
        assert_eq!(old.appearance, transit_ui_studio::theme::Appearance::Light);
    }

    #[test]
    fn one_bad_field_does_not_discard_other_preferences_or_future_data() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let original = json!({
            "header_width": "future-size",
            "window_size": [1234, 789],
            "audio": {"backend": "future-driver", "future_calibration": [1, 2, 3]},
            "io_maps": [{"future_map": true}],
            "future_preference": {"keep": true}
        });
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert_eq!(ui.window_size, [1234.0, 789.0]);
        assert_eq!(ui.header_width, transit_ui_studio::UiState::default().header_width);
        ui.show_mixer = true;
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        for key in ["header_width", "audio", "io_maps", "future_preference"] {
            assert_eq!(saved[key], original[key], "preserve {key}");
        }
        assert_eq!(saved["show_mixer"], true);
    }

    #[test]
    fn retired_track_height_drops_on_an_otherwise_unchanged_settings_save() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let expected = serde_json::to_value(transit_ui_studio::UiState::default()).unwrap();
        for height in [None, Some(json!(46)), Some(json!(200)), Some(json!("future-size"))] {
            let mut raw = expected.clone();
            if let Some(height) = height {
                raw["track_height"] = height;
            }
            raw["future_preference"] = json!({"keep":true});
            std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
            let loaded = load_ui(&path).unwrap().unwrap();
            assert_eq!(serde_json::to_value(&loaded).unwrap(), expected);
            save_ui(&path, &loaded).unwrap();
            let saved = read_ui(&path).unwrap().unwrap();
            assert!(saved.get("track_height").is_none());
            assert_eq!(saved["future_preference"], raw["future_preference"]);
            assert_eq!(serde_json::to_value(load_ui(&path).unwrap().unwrap()).unwrap(), expected);
        }
    }

    #[test]
    fn changed_nested_preferences_keep_unknown_siblings() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        std::fs::write(&path, br#"{"keys":{"velocity":80,"future":17}}"#).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        ui.keys.velocity = 90;
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["keys"]["velocity"], 90);
        assert_eq!(saved["keys"]["future"], 17);
    }

    #[test]
    fn unreadable_settings_are_not_overwritten() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        for bytes in [b"{broken".to_vec(), b"[]".to_vec(), vec![b' '; MAX_UI_BYTES as usize + 1]] {
            std::fs::write(&path, &bytes).unwrap();
            assert!(save_ui(&path, &Default::default()).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn temporary_autosaves_remove_only_the_owned_directory_on_drop() {
        let first = TemporaryAutosave::new().unwrap();
        let second = TemporaryAutosave::new().unwrap();
        let path = first.path().to_path_buf();
        std::fs::create_dir(path.join("Autosave")).unwrap();
        std::fs::write(path.join("Autosave/session.transit"), b"test").unwrap();
        drop(first);
        assert!(!path.exists());
        assert!(second.path().exists());
    }
}

#[cfg(test)]
mod array_preservation_tests {
    use super::*;

    #[test]
    fn changing_lists_keeps_future_fields_on_retained_entries() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState::default();
        ui.remember_recent(Path::new("old.transit"), 1);
        ui.io_maps.push(transit_engine::model::IoMap::for_device("Test", "Device", 2, 2));
        let mut raw = serde_json::to_value(&ui).unwrap();
        raw["recent_files"][0]["future"] = 17.into();
        raw["io_maps"][0]["future"] = 18.into();
        raw["io_maps"][0]["paths"][0]["future"] = 19.into();
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        ui.remember_recent(Path::new("new.transit"), 2);
        ui.io_maps[0].outputs = 4;
        ui.io_maps[0].paths[0].channels = vec![1];
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["recent_files"][1]["future"], 17);
        assert_eq!(saved["io_maps"][0]["future"], 18);
        assert_eq!(saved["io_maps"][0]["paths"][0]["future"], 19);
        assert_eq!(saved["io_maps"][0]["outputs"], 4);
        assert_eq!(saved["io_maps"][0]["paths"][0]["channels"], serde_json::json!([1]));
    }

    #[test]
    fn temporary_autosaves_made_at_the_same_instant_get_distinct_folders() {
        let barrier = std::sync::Barrier::new(16);
        let made: Vec<Vec<TemporaryAutosave>> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..16)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        (0..50).map(|_| TemporaryAutosave::new().expect("every caller gets its own folder")).collect()
                    })
                })
                .collect();
            workers.into_iter().map(|worker| worker.join().unwrap()).collect()
        });
        let mut paths: Vec<_> = made.iter().flatten().map(|dir| dir.path().to_path_buf()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 16 * 50);
    }
}

#[cfg(test)]
mod sync_preference_tests {
    use super::*;
    use transit_engine::model::midi_sync::{SyncChange, SyncMode, SyncPort, SyncPrefs, SyncSwitch};

    fn input() -> SyncPort {
        SyncPort { backend: "fake".into(), name: "In".into(), ..Default::default() }
    }

    fn output() -> SyncPort {
        SyncPort { backend: "fake".into(), name: "Out".into(), ..Default::default() }
    }

    fn configured() -> SyncPrefs {
        let mut prefs = SyncPrefs::default();
        let changes = [
            SyncChange::InputMode { port: input(), mode: SyncMode::Transport },
            SyncChange::OutputSwitch { port: output(), switch: SyncSwitch::Transport, on: true },
        ];
        prefs.transact(&changes, true).unwrap();
        prefs
    }

    /// ADR 0043 slice 1: the sync preferences are written only when set, and a set configuration
    /// is read back by the app's loader, which keeps only keys it knows (negative control: without
    /// the omitted-key list, the loader dropped the saved configuration here).
    #[test]
    fn sync_preferences_are_written_only_when_set_and_load_back() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        save_ui(&path, &transit_ui_studio::UiState::default()).unwrap();
        assert!(read_ui(&path).unwrap().unwrap().get("midi_sync").is_none(), "the default state writes no sync key");
        assert!(load_ui(&path).unwrap().unwrap().midi_sync.is_empty());
        let ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        assert!(read_ui(&path).unwrap().unwrap()["midi_sync"]["inputs"].is_array());
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, configured(), "the loader keeps the omitted-when-default key");
    }

    /// A configuration set back to its defaults leaves `ui.json` (negative control: without the
    /// removal, the merge that keeps every key a save leaves out brought the old value back).
    #[test]
    fn a_sync_configuration_back_at_its_defaults_leaves_ui_json() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        ui.midi_sync = SyncPrefs::default();
        save_ui(&path, &ui).unwrap();
        assert!(read_ui(&path).unwrap().unwrap().get("midi_sync").is_none());
        assert!(load_ui(&path).unwrap().unwrap().midi_sync.is_empty(), "the old configuration is not revived");
    }

    /// Clearing the last input while an output entry remains: the old inputs leave the file and a
    /// reload does not revive the cleared source (negative control: with the reset removal only at
    /// the top level, the reload restored the input here).
    #[test]
    fn an_input_only_reset_keeps_the_outputs_and_does_not_revive_the_source() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        ui.midi_sync.transact(&[SyncChange::InputMode { port: input(), mode: SyncMode::Off }], true).unwrap();
        assert!(ui.midi_sync.inputs.is_empty() && ui.midi_sync.outputs.len() == 1);
        save_ui(&path, &ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, ui.midi_sync, "the cleared source is not revived");
        let saved = read_ui(&path).unwrap().unwrap();
        assert!(saved["midi_sync"].get("inputs").is_none() && saved["midi_sync"]["outputs"].is_array());
    }

    /// Clearing the last output while an input entry remains, the symmetric case (negative
    /// control: with the reset removal only at the top level, the reload restored the output here).
    #[test]
    fn an_output_only_reset_keeps_the_inputs_and_does_not_revive_the_output() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        ui.midi_sync.transact(&[SyncChange::OutputSwitch { port: output(), switch: SyncSwitch::Transport, on: false }], true).unwrap();
        assert!(ui.midi_sync.outputs.is_empty() && ui.midi_sync.inputs.len() == 1);
        save_ui(&path, &ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, ui.midi_sync, "the cleared output is not revived");
        let saved = read_ui(&path).unwrap().unwrap();
        assert!(saved["midi_sync"].get("outputs").is_none() && saved["midi_sync"]["inputs"].is_array());
    }

    /// A complete reset removes the known sync values and keeps an unknown sibling a newer version
    /// wrote inside `midi_sync`; the container goes only when nothing remains in it (negative
    /// controls: removing the whole container on a reset lost the sibling here; keeping an emptied
    /// container left `midi_sync: {}` at the second reset).
    #[test]
    fn a_complete_reset_keeps_unknown_sync_data_and_removes_the_container_only_when_empty() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        let mut raw = read_ui(&path).unwrap().unwrap();
        raw["midi_sync"]["future_setting"] = 7.into();
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        ui.midi_sync = SyncPrefs::default();
        save_ui(&path, &ui).unwrap();
        assert_eq!(read_ui(&path).unwrap().unwrap()["midi_sync"], serde_json::json!({"future_setting": 7}), "known keys go, the sibling stays");
        assert!(load_ui(&path).unwrap().unwrap().midi_sync.is_empty(), "the reset configuration is not revived");
        let settled = std::fs::read(&path).unwrap();
        save_ui(&path, &ui).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), settled, "a later save leaves the file as it is");
        // Nothing unknown inside: the reset removes the container.
        let other = dir.path().join("other.json");
        save_ui(&other, &transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() }).unwrap();
        save_ui(&other, &ui).unwrap();
        assert!(read_ui(&other).unwrap().unwrap().get("midi_sync").is_none(), "an emptied container goes");
    }

    /// ADR 0043 amendment 2026-12-07 (2), item 3, rule 1: a stored `following` value is kept
    /// exactly through an unrelated save whatever it is (here a value no build writes), and an
    /// explicit Off that leaves no request removes it while the unknown siblings stay.
    #[test]
    fn a_stored_following_value_survives_an_unrelated_save_and_goes_with_its_request() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        let mut raw = read_ui(&path).unwrap().unwrap();
        raw["midi_sync"]["following"] = serde_json::json!({"odd": [1, null]});
        raw["midi_sync"]["future_setting"] = 7.into();
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let mut ui2 = load_ui(&path).unwrap().unwrap();
        assert_eq!(ui2.midi_sync.following, Some(serde_json::json!({"odd": [1, null]})), "read as stored");
        ui2.midi_sync.transact(&[SyncChange::OutputDelay { port: output(), ms: 4.0 }], true).unwrap();
        save_ui(&path, &ui2).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["midi_sync"]["following"], serde_json::json!({"odd": [1, null]}), "an unrelated save writes it back unchanged");
        ui2.midi_sync.transact(&[SyncChange::InputMode { port: input(), mode: SyncMode::Off }], true).unwrap();
        save_ui(&path, &ui2).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert!(saved["midi_sync"].get("following").is_none(), "no request: following removed");
        assert_eq!(saved["midi_sync"]["future_setting"], 7, "the unknown sibling stays");
        ui = load_ui(&path).unwrap().unwrap();
        assert_eq!(ui.midi_sync.following, None);
    }

    /// Editing a port's preferences keeps the unknown fields a newer version wrote on that port's
    /// entry and inside its port (negative control: with the sync lists replaced as a whole, the
    /// entry's unknown field was lost here).
    #[test]
    fn an_edit_that_keeps_a_port_entry_keeps_its_unknown_fields() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        let mut raw = read_ui(&path).unwrap().unwrap();
        raw["midi_sync"]["inputs"][0]["future"] = 17.into();
        raw["midi_sync"]["inputs"][0]["port"]["future_port"] = 18.into();
        raw["midi_sync"]["outputs"][0]["future"] = 19.into();
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let changes = [SyncChange::InputDelay { port: input(), ms: 5.0 }, SyncChange::OutputDelay { port: output(), ms: 3.0 }];
        ui.midi_sync.transact(&changes, true).unwrap();
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["midi_sync"]["inputs"][0]["future"], 17, "the retained input entry keeps its unknown field");
        assert_eq!(saved["midi_sync"]["inputs"][0]["port"]["future_port"], 18);
        assert_eq!(saved["midi_sync"]["outputs"][0]["future"], 19);
        assert_eq!(saved["midi_sync"]["inputs"][0]["input_delay_ms"], 5.0);
        assert_eq!(saved["midi_sync"]["outputs"][0]["output_delay_ms"], 3.0);
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, ui.midi_sync);
    }

    /// A stored port entry whose identity omits fields (here `ordinal` and `id` on the first
    /// input, `backend` and `id` on the second, `id` alone on the output) is the entry this version
    /// writes for it: an edit keeps its unknown fields (ADR 0043 amendment 2026-12-06, installment
    /// 1b ruling 7's preservation gap; negative control: with omitted fields matching nothing, the
    /// edit treated each entry as removed and added and lost its unknown fields).
    #[test]
    fn an_edit_keeps_unknown_fields_on_an_entry_whose_identity_omits_fields() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let stored = serde_json::json!({"midi_sync": {
            "inputs": [
                {"port": {"backend": "fake", "name": "In"}, "mode": "transport", "future": 17},
                {"port": {"name": "Bare", "ordinal": 0}, "input_delay_ms": 2.0, "future": 21},
            ],
            "outputs": [{"port": {"backend": "fake", "name": "Out", "ordinal": 0, "future_port": 18}, "transport": true, "future": 19}],
        }});
        std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert_eq!(ui.midi_sync.inputs.len(), 2);
        let bare = SyncPort { name: "Bare".into(), ..Default::default() };
        let changes = [
            SyncChange::InputDelay { port: input(), ms: 5.0 },
            SyncChange::InputDelay { port: bare, ms: 4.0 },
            SyncChange::OutputDelay { port: output(), ms: 3.0 },
        ];
        ui.midi_sync.transact(&changes, true).unwrap();
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["midi_sync"]["inputs"][0]["future"], 17, "the input entry without ordinal and id keeps its unknown field");
        assert_eq!(saved["midi_sync"]["inputs"][1]["future"], 21, "the entry without backend and id keeps its unknown field");
        assert_eq!(saved["midi_sync"]["outputs"][0]["future"], 19, "the output entry without id keeps its unknown field");
        assert_eq!(saved["midi_sync"]["outputs"][0]["port"]["future_port"], 18);
        assert_eq!(saved["midi_sync"]["inputs"][0]["input_delay_ms"], 5.0);
        assert_eq!(saved["midi_sync"]["inputs"][1]["input_delay_ms"], 4.0);
        assert_eq!(saved["midi_sync"]["outputs"][0]["output_delay_ms"], 3.0);
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, ui.midi_sync);
    }

    /// Restored duplicates of one input, both requesting a source (round 3 review finding 5): a
    /// delay edit keeps both entries, each with its own unknown fields, and the request stays
    /// ambiguous after the save and reload; an explicit choice then keeps the first entry with its
    /// unknown fields, and the later duplicate (its delay and unknown fields) is gone from the file.
    #[test]
    fn a_delay_edit_keeps_duplicate_inputs_and_their_unknown_fields() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let stored = serde_json::json!({"midi_sync": {"inputs": [
            {"port": {"backend": "fake", "name": "In"}, "mode": "transport", "input_delay_ms": 1.0, "future": 1},
            {"port": {"backend": "fake", "name": "In", "ordinal": 0, "id": ""}, "mode": "transport", "input_delay_ms": 2.0, "future": 2},
        ]}});
        std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert!(ui.midi_sync.requested_source().is_none(), "ambiguous as restored");
        ui.midi_sync.transact(&[SyncChange::InputDelay { port: input(), ms: 5.0 }], true).unwrap();
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        let inputs = saved["midi_sync"]["inputs"].as_array().unwrap();
        let kept: Vec<_> = inputs.iter().map(|i| (i["future"].clone(), i["input_delay_ms"].clone())).collect();
        assert_eq!(kept, [(1.into(), 5.0.into()), (2.into(), 5.0.into())], "both entries, each with its own unknown field");
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert!(ui.midi_sync.requested_source().is_none(), "still ambiguous after the reload");
        ui.midi_sync.transact(&[SyncChange::InputMode { port: input(), mode: SyncMode::Transport }], true).unwrap();
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["midi_sync"]["inputs"].as_array().map(Vec::len), Some(1), "the later duplicate is gone");
        assert_eq!(saved["midi_sync"]["inputs"][0]["future"], 1, "the first keeps its unknown field");
        assert!(load_ui(&path).unwrap().unwrap().midi_sync.requested_source().is_some());
    }

    /// The round 4 review's pairing case: `[Off, delay 1, future A]` and `[Transport, delay 2,
    /// future B]` name one input; a delay edit to zero leaves the first at its defaults. It stays
    /// (another entry names its port), so each entry keeps its own unknown field after the save
    /// and reload and the Transport entry stays the requested source (negative control: with the
    /// defaulted duplicate dropped, the surviving Transport entry was written with A, and B lost).
    #[test]
    fn a_delay_edit_to_zero_keeps_each_duplicate_inputs_unknown_fields() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let stored = serde_json::json!({"midi_sync": {"inputs": [
            {"port": {"backend": "fake", "name": "In"}, "mode": "off", "input_delay_ms": 1.0, "future": "A"},
            {"port": {"backend": "fake", "name": "In"}, "mode": "transport", "input_delay_ms": 2.0, "future": "B"},
        ]}});
        std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        ui.midi_sync.transact(&[SyncChange::InputDelay { port: input(), ms: 0.0 }], true).unwrap();
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        let kept: Vec<_> = saved["midi_sync"]["inputs"].as_array().unwrap().iter().map(|i| (i["mode"].clone(), i["future"].clone())).collect();
        assert_eq!(kept, [("off".into(), "A".into()), ("transport".into(), "B".into())], "each entry with its own unknown field");
        let reloaded = load_ui(&path).unwrap().unwrap();
        assert_eq!(reloaded.midi_sync.requested_source().map(|i| (i.mode, i.input_delay_ms)), Some((SyncMode::Transport, 0.0)));
    }

    /// The default state still writes no sync key, and a configuration set and then reset gives
    /// back the default file byte for byte (negative control: with the key written at its
    /// default, the default file carried `midi_sync` here).
    #[test]
    fn the_default_state_writes_no_sync_key_and_a_reset_gives_back_the_default_file() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState::default();
        save_ui(&path, &ui).unwrap();
        assert!(read_ui(&path).unwrap().unwrap().get("midi_sync").is_none(), "the default state writes no sync key");
        let default_file = std::fs::read(&path).unwrap();
        ui.midi_sync = configured();
        save_ui(&path, &ui).unwrap();
        ui.midi_sync = SyncPrefs::default();
        save_ui(&path, &ui).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), default_file);
    }

    fn future_setting(path: &Path) -> serde_json::Value {
        read_ui(path).unwrap().unwrap()["midi_sync"]["future_setting"].clone()
    }

    /// Configured, reset, reloaded, enabled again and reloaded: the unknown sibling a newer version
    /// wrote inside `midi_sync` stays at every step (negative control: when the known part read
    /// nothing, the save replaced the stored object whole and lost the sibling at the re-enable).
    #[test]
    fn unknown_sync_data_kept_by_a_reset_stays_when_sync_is_enabled_again() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut ui = transit_ui_studio::UiState { midi_sync: configured(), ..Default::default() };
        save_ui(&path, &ui).unwrap();
        let mut raw = read_ui(&path).unwrap().unwrap();
        raw["midi_sync"]["future_setting"] = 7.into();
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        ui.midi_sync = SyncPrefs::default();
        save_ui(&path, &ui).unwrap();
        assert_eq!(read_ui(&path).unwrap().unwrap()["midi_sync"], serde_json::json!({"future_setting": 7}), "the reset keeps the sibling");
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert!(ui.midi_sync.is_empty(), "the reset configuration is not revived");
        assert_eq!(future_setting(&path), 7, "a reload writes nothing");
        ui.midi_sync.transact(&[SyncChange::InputMode { port: input(), mode: SyncMode::Transport }], true).unwrap();
        save_ui(&path, &ui).unwrap();
        assert_eq!(future_setting(&path), 7, "enabling an input again keeps the sibling");
        assert!(read_ui(&path).unwrap().unwrap()["midi_sync"]["inputs"].is_array());
        let mut back = load_ui(&path).unwrap().unwrap();
        assert_eq!(back.midi_sync, ui.midi_sync, "the enabled input loads back");
        assert_eq!(future_setting(&path), 7);
        back.midi_sync.transact(&[SyncChange::OutputSwitch { port: output(), switch: SyncSwitch::Transport, on: true }], true).unwrap();
        save_ui(&path, &back).unwrap();
        assert_eq!(future_setting(&path), 7, "enabling an output keeps the sibling");
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, back.midi_sync);
    }

    /// The first activation over a `midi_sync` object holding only data this version does not know
    /// keeps that data (negative control: the activation replaced the object whole).
    #[test]
    fn the_first_activation_over_unknown_only_sync_data_keeps_it() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let future = serde_json::json!({"future_setting": 7, "future_block": {"keep": [1, 2]}});
        std::fs::write(&path, serde_json::to_vec(&serde_json::json!({"midi_sync": future})).unwrap()).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert!(ui.midi_sync.is_empty());
        ui.midi_sync.transact(&[SyncChange::OutputSwitch { port: output(), switch: SyncSwitch::Transport, on: true }], true).unwrap();
        save_ui(&path, &ui).unwrap();
        let saved = read_ui(&path).unwrap().unwrap();
        assert_eq!(saved["midi_sync"]["future_setting"], future["future_setting"]);
        assert_eq!(saved["midi_sync"]["future_block"], future["future_block"]);
        assert!(saved["midi_sync"]["outputs"].is_array());
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, ui.midi_sync);
    }

    /// The rule at a nested level, on synthetic values (this version's sync schema has no nested
    /// object written only when set): an object written again where nothing known was read, at
    /// the container and below it, keeps the unknown fields stored there (negative control: the
    /// write replaced the stored object whole).
    #[test]
    fn an_object_written_again_where_nothing_known_was_read_keeps_unknown_fields_at_every_level() {
        let mut raw = serde_json::json!({"midi_sync": {"known": 1, "nested": {"future": 2}}, "future_top": 3});
        let previous = serde_json::json!({"midi_sync": {"known": 1}});
        let current = serde_json::json!({"midi_sync": {"known": 1, "nested": {"value": 4}}});
        merge_ui(&mut raw, &previous, &current);
        assert_eq!(raw, serde_json::json!({"midi_sync": {"known": 1, "nested": {"future": 2, "value": 4}}, "future_top": 3}));
        let mut raw = serde_json::json!({"midi_sync": {"nested": {"future": 2}}});
        merge_ui(&mut raw, &serde_json::json!({}), &current);
        assert_eq!(raw, serde_json::json!({"midi_sync": {"known": 1, "nested": {"future": 2, "value": 4}}}));
    }

    /// A stored `midi_sync` this version cannot read is absent from what the save read, so the
    /// merge cannot tell its known fields from unknown ones: the enabled output still loads back
    /// (negative control: without the load-back check, the unreadable value stayed and the reload
    /// lost the output).
    #[test]
    fn an_unreadable_sync_value_never_hides_a_new_configuration() {
        let dir = TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        std::fs::write(&path, br#"{"midi_sync":{"inputs":"future-format","future_setting":7},"future_top":3}"#).unwrap();
        let mut ui = load_ui(&path).unwrap().unwrap();
        assert!(ui.midi_sync.is_empty());
        save_ui(&path, &ui).unwrap();
        assert_eq!(read_ui(&path).unwrap().unwrap()["midi_sync"]["inputs"], "future-format", "an untouched unreadable value stays");
        ui.midi_sync.transact(&[SyncChange::OutputSwitch { port: output(), switch: SyncSwitch::Transport, on: true }], true).unwrap();
        save_ui(&path, &ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().midi_sync, ui.midi_sync, "the enabled output loads back");
        assert_eq!(read_ui(&path).unwrap().unwrap()["future_top"], 3);
    }
}
