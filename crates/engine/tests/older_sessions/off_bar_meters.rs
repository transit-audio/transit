//! Opening a session whose file has a meter change inside a bar (#877): the open corrects it, says
//! so where every surface reads it, and the session is modified until it is saved.

use serde_json::{Value, json};
use transit_engine::Engine;
use transit_model::{Session, SourceId};

/// What the load says of each change, in the log and in the reply.
const EVERY: [&str; 2] = [
    "the 3/4 meter change at tick 4800 moved to the bar line at tick 3840",
    "the 5/4 meter change at tick 5760 collides with the meter change at tick 3840 and was dropped",
];

const SAID: &str = "Meter change not applied: 5/4 at bar 2, beat 3 (3/4 stays at the start of bar 2). \
                    Meter change moved to a bar line: 3/4 from bar 2, beat 2 to the start of bar 2. \
                    A meter change starts on a bar line, and each bar line holds one.";

/// [`SAID`] as the status line says it: how many and where they all are, first.
fn shown() -> String {
    format!("2 meter changes corrected; the log lists every one. {SAID}")
}

/// `s` as a file with 4/4, 3/4 at beat 2 of bar 2 and 5/4 at beat 3 of it.
fn off_bar(s: &Session) -> String {
    let mut v: Value = serde_json::from_str(&s.to_json().unwrap()).unwrap();
    v["tempo"]["meters"] = json!([
        {"tick": 0, "numerator": 4, "denominator": 4},
        {"tick": 4800, "numerator": 3, "denominator": 4},
        {"tick": 5760, "numerator": 5, "denominator": 4}
    ]);
    v.to_string()
}

fn meters(e: &Engine) -> Vec<(i64, u32, u32)> {
    e.session().tempo.meters().iter().map(|m| (m.tick, m.numerator, m.denominator)).collect()
}

fn notices(e: &Engine) -> Vec<String> {
    e.notices().events().map(|n| n.reason.clone()).collect()
}

#[test]
fn opening_says_what_changed_and_the_session_is_modified_until_saved() {
    let dir = transit_test_support::TestDir::new("off-bar-meters");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.transit").to_string_lossy().into_owned();
    std::fs::write(&path, off_bar(&Session::default())).unwrap();
    let mut e = Engine::default();
    e.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(meters(&e), [(0, 4, 4), (3840, 3, 4)]);
    assert_eq!(e.messages, [EVERY[0].to_string(), EVERY[1].to_string(), shown()]);
    assert_eq!(notices(&e), [shown()]);
    assert!(e.is_dirty(), "the open session differs from its file");
    // An edit undone leaves it as it was: still not what the file holds.
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.is_dirty());

    e.execute("session.save", &json!({})).unwrap();
    assert!(!e.is_dirty());
    let mut again = Engine::default();
    again.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(meters(&again), [(0, 4, 4), (3840, 3, 4)]);
    assert!(again.messages.is_empty() && notices(&again).is_empty() && !again.is_dirty(), "said once: {:?}", again.messages);
}

/// Opening does not write the file: left unsaved, the next open corrects it and says so again.
#[test]
fn a_session_not_saved_after_the_correction_says_it_again() {
    let dir = transit_test_support::TestDir::new("off-bar-meters-unsaved");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.transit").to_string_lossy().into_owned();
    let file = off_bar(&Session::default());
    std::fs::write(&path, &file).unwrap();
    for _ in 0..2 {
        let mut e = Engine::default();
        e.execute("session.open", &json!({"path": path})).unwrap();
        assert_eq!(notices(&e), [shown()]);
        e.execute("session.close", &json!({})).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), file);
    }
}

/// The reply of an open or a revert has every load note, for a caller that shows no status line.
#[test]
fn the_reply_has_the_load_notes() {
    let dir = transit_test_support::TestDir::new("off-bar-meters-reply");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.transit").to_string_lossy().into_owned();
    std::fs::write(&path, off_bar(&Session::default())).unwrap();
    let mut e = Engine::default();
    assert_eq!(e.execute("session.open", &json!({"path": path})).unwrap()["notes"], json!(EVERY));
    assert_eq!(e.execute("session.revert", &json!({})).unwrap()["notes"], json!(EVERY));
    e.execute("session.save", &json!({})).unwrap();
    assert_eq!(e.execute("session.open", &json!({"path": path})).unwrap()["notes"], json!([]), "nothing to say of a corrected file");

    // More changes than the status line names, and than the message list holds: the reply has all.
    let mut v: Value = serde_json::from_str(&Session::default().to_json().unwrap()).unwrap();
    v["tempo"]["meters"] = (0..=150).map(|i| json!({"tick": i * 3840 + 960 * i.min(1), "numerator": 4, "denominator": 4})).collect();
    std::fs::write(&path, v.to_string()).unwrap();
    let reply = e.execute("session.open", &json!({"path": path})).unwrap();
    let notes = reply["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 150, "{reply}");
    assert!(notes.iter().all(|n| n.as_str().unwrap().contains(" moved to the bar line at tick ")), "{reply}");
}

/// The engine keeps its last 100 messages: a session with more missing files than that still says
/// what became of its meter changes.
#[test]
fn many_missing_files_do_not_hide_the_correction() {
    let mut s = Session::default();
    for i in 0..150 {
        let id = SourceId(s.alloc());
        s.sources.push(transit_model::Source {
            id,
            name: format!("gone {i}"),
            path: format!("Audio Files/gone {i}.wav"),
            channels: 1,
            frames: 4_800,
            sample_rate: 48_000,
            format: transit_audio_io::FileFormat::Wav,
            time_reference: 0,
            unsaved: false,
            disk: false,
        });
    }
    let mut e = Engine::default();
    let missing = transit_engine::io::open_session_bytes(&mut e, "Song.transit", off_bar(&s).as_bytes()).unwrap();
    assert_eq!(missing.len(), 150);
    assert!(!e.messages.iter().any(|m| m.contains(SAID)), "the message list no longer holds it");
    assert_eq!(notices(&e), [shown()]);
    assert!(e.is_dirty());
}

/// A crash with such a session open in an older build: its autosave holds the change as it was.
#[test]
fn a_recovered_session_says_it_too() {
    let dir = transit_test_support::TestDir::new("off-bar-meters-recovered");
    let root = dir.join("Autosave");
    let mut made = Engine::default();
    made.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let writer = transit_engine::autosave::Autosaver::new(root.clone());
    writer.write(made.session_arc(), None, None);
    drop(writer);
    let left = transit_engine::autosave::leftovers(&root).remove(0);
    let file = std::fs::read_dir(&left.dir).unwrap().flatten().map(|f| f.path()).find(|p| p.extension().is_some_and(|x| x == "transit")).unwrap();
    std::fs::write(&file, off_bar(made.session())).unwrap();
    let mut e = Engine::default();
    transit_engine::autosave::recover(&mut e, &left).unwrap();
    assert_eq!(meters(&e), [(0, 4, 4), (3840, 3, 4)]);
    assert_eq!(notices(&e), [shown()]);
}
