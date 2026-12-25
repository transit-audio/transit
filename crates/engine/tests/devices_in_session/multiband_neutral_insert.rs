//! A fresh Multiband Dynamics insert in a session (#816): rendered through the real path (the session,
//! `mix.insert`, the mixer's plug-in instance), the track's output is the same bits as without the
//! insert, at several block sizes; with Over the top's values given it is not.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;
use transit_engine::Engine;
use transit_midi::{Note, Sequence};
use transit_model::{ChannelFormat, Clip, Insert, TrackKind};
use transit_time::Range;

fn bits(x: &[Vec<f32>]) -> Vec<u32> {
    x.iter().flatten().map(|v| v.to_bits()).collect()
}

#[test]
fn a_fresh_insert_renders_the_same_bits_as_no_insert() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    {
        let s = e.session_mut();
        let mut seq = Sequence::default();
        for (pitch, start) in [(36u8, 0i64), (48, 300), (60, 700)] {
            seq.notes.push(Note { pitch, velocity: 120, release_velocity: 0, channel: 0, start, length: 500 });
        }
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.instrument = Some(Insert::new("macro_oscillator"));
        tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "n", 0, 96_000, seq));
    }
    let range = Range::new(0, 48_000);
    let blocks = [32usize, 256, 1024];
    let dry: Vec<_> = blocks.iter().map(|&b| transit_mix::render_range(e.session(), range, b)).collect();
    assert!(dry[0].iter().flatten().any(|v| v.abs() > 0.01), "the track sounds");
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "multiband_dynamics"})).unwrap();
    let ins = e.session().track(t).unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(ins.preset, "Neutral");
    assert_eq!(ins.params.get("depth").copied(), Some(0.0));
    for (b, d) in blocks.iter().zip(&dry) {
        let wet = transit_mix::render_range(e.session(), range, *b);
        assert!(bits(&wet) == bits(d), "block {b}: the fresh insert changed the output");
    }
    // Negative control: the former default (Over the top's Depth and ratios) changes the output.
    let mut params = serde_json::Map::new();
    params.insert("depth".into(), json!(100.0));
    for band in ["low", "mid", "high"] {
        params.insert(format!("{band}_ratio_down"), json!(8.0));
        params.insert(format!("{band}_ratio_up"), json!(3.0));
    }
    e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": params})).unwrap();
    let wet = transit_mix::render_range(e.session(), range, 256);
    assert!(bits(&wet) != bits(&dry[1]), "Over the top's values left the output unchanged");
}
