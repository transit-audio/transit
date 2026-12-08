//! The merge rules for `ui.json` (moved from the app's settings module so the studio's own
//! immediate writers share them): reading a settings file into the state, keeping unknown fields
//! and unchanged raw values on save, and the omitted-when-default subtrees (`midi_sync`).

/// The most bytes of `ui.json` the app reads, so the most any writer of it may write.
pub const MAX_UI_BYTES: u64 = 4 * 1024 * 1024;

/// Recover independent preferences even if a newer version wrote an unsupported field value.
pub fn decode_ui(value: serde_json::Value) -> Result<crate::UiState, String> {
    let fields = value.as_object().ok_or("Settings must be a JSON object")?;
    let mut accepted = serde_json::Map::new();
    let mut ui = crate::UiState::default();
    let defaults = serde_json::to_value(&ui).map_err(|error| error.to_string())?;
    for (key, value) in fields {
        // Unknown fields stay in the raw file; do not repeatedly deserialize them. A known key the
        // default state omits (written only when it differs from its default) is not unknown.
        if defaults.get(key).is_none() && !crate::UiState::OMITTED_WHEN_DEFAULT.contains(&key.as_str()) {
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
pub fn merge_ui(raw: &mut serde_json::Value, previous: &serde_json::Value, current: &serde_json::Value) {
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
            let read = previous.get(key).or_else(|| crate::UiState::OMITTED_WHEN_DEFAULT.contains(&scope).then_some(&nothing_known));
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
            if current.contains_key(key) || !crate::UiState::OMITTED_WHEN_DEFAULT.contains(&scope) {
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
pub fn write_unreadable_back(raw: &mut serde_json::Value, current: &serde_json::Value) -> Result<(), String> {
    let loaded = serde_json::to_value(decode_ui(raw.clone())?).map_err(|error| error.to_string())?;
    let Some(fields) = raw.as_object_mut() else { return Ok(()) };
    for key in crate::UiState::OMITTED_WHEN_DEFAULT {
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

/// Merges the known key `key` of `ui` into the settings file `raw` (as read from disk) by the same
/// rules a whole save uses ([`merge_ui`], then [`write_unreadable_back`]), touching no other key: the
/// file's unknown fields inside `key` and its entries stay, a known value back at its default is
/// removed (and an omitted-when-default container left empty goes), and every other key stays as
/// it is on disk. For an immediate writer of one preference between the app's checkpoints, so the
/// checkpoint that follows finds the key already saved and changes nothing there. Returns whether
/// `raw` changed.
pub fn merge_key(raw: &mut serde_json::Value, ui: &crate::UiState, key: &str) -> Result<bool, String> {
    let mut saved = ui.clone();
    saved.plugin_windows.clear();
    let only = |value: serde_json::Value| -> serde_json::Value {
        let mut picked = serde_json::Map::new();
        if let Some(v) = value.get(key) {
            picked.insert(key.to_owned(), v.clone());
        }
        serde_json::Value::Object(picked)
    };
    let previous = only(serde_json::to_value(decode_ui(raw.clone())?).map_err(|error| error.to_string())?);
    let current = only(serde_json::to_value(saved).map_err(|error| error.to_string())?);
    let original = raw.clone();
    merge_ui(raw, &previous, &current);
    let loaded = only(serde_json::to_value(decode_ui(raw.clone())?).map_err(|error| error.to_string())?);
    if loaded.get(key) != current.get(key) {
        // The stored value could not be read: written from the state alone (see write_unreadable_back).
        let fields = raw.as_object_mut().ok_or("Settings must be a JSON object")?;
        match current.get(key) {
            Some(value) => fields.insert(key.to_owned(), value.clone()),
            None => fields.remove(key),
        };
    }
    Ok(*raw != original)
}
