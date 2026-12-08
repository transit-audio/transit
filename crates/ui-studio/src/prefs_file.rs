//! Writing a few preferences into `ui.json` now, between the app's own checkpoints: the file is
//! read, the named keys replaced, every other key kept as it is on disk, and the result written
//! atomically (a new file renamed over the old one).

/// Replaces `keys` in the settings file at `path`, keeping every other saved key. With no file
/// yet, `ui` is the starting point (its open editors left out). `tag` names the temporary file.
pub(crate) fn merge_keys(path: &std::path::Path, ui: &crate::UiState, tag: &str, keys: Vec<(&str, serde_json::Value)>) -> Result<(), String> {
    merge_with(path, ui, tag, |obj| {
        for (key, v) in keys {
            obj.insert(key.into(), v);
        }
    })
}

/// [`merge_keys`] with the change made by `change` on the file's top-level object as it is on
/// disk (for one entry of a map: issue #153's `editor_scale`).
pub(crate) fn merge_with(
    path: &std::path::Path,
    ui: &crate::UiState,
    tag: &str,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> Result<(), String> {
    merge_raw(path, ui, tag, |value| {
        change(value.as_object_mut().ok_or("Settings must be an object")?);
        Ok(true)
    })
}

/// Writes the known key `key` of `ui` into the settings file at `path` now, by the merge rules the
/// app's preference checkpoint uses ([`crate::prefs_merge::merge_key`]): unknown fields inside it
/// are kept, a value back at its default is removed, every other key stays as it is on disk. An
/// unchanged file is not rewritten.
pub(crate) fn merge_known(path: &std::path::Path, ui: &crate::UiState, tag: &str, key: &str) -> Result<(), String> {
    merge_raw(path, ui, tag, |value| crate::prefs_merge::merge_key(value, ui, key))
}

/// [`merge_with`] on the whole file value; `change` says whether it changed anything (an existing
/// file it did not change is not rewritten; with no file yet, `ui` is written).
fn merge_raw(
    path: &std::path::Path,
    ui: &crate::UiState,
    tag: &str,
    change: impl FnOnce(&mut serde_json::Value) -> Result<bool, String>,
) -> Result<(), String> {
    use std::io::{Read, Write};
    let mut created = false;
    let mut value = match std::fs::File::open(path) {
        Ok(f) => {
            let mut bytes = Vec::new();
            f.take(crate::prefs_merge::MAX_UI_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            if bytes.len() as u64 > crate::prefs_merge::MAX_UI_BYTES {
                return Err("Settings file exceeds the 4 MiB limit".into());
            }
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|e| e.to_string())?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            created = true;
            let mut saved = ui.clone();
            saved.plugin_windows.clear();
            serde_json::to_value(saved).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    if !change(&mut value)? && !created {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > crate::prefs_merge::MAX_UI_BYTES {
        // The app refuses to read a larger file: never replace a loadable one with it.
        return Err("Settings file exceeds the 4 MiB limit".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
    let tmp = path.with_extension(format!("{tag}.{}.{nonce}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}
