//! Review of #614 paths step 4.1, C1, end to end: a real mix with presentation confirmed, a Locate
//! whose discarded interval ends exactly at an application the writer already reported, and the
//! interface's write pass taking every published report (#614 paths, design b.5, I3).

use super::*;

/// Track W rides its Volume in Write (a new value before every 512-sample block), compensation on,
/// another track's insert reporting 512 samples (Main's padding after W's fader: `q = k + 512`).
/// Two blocks are rendered and presented; the third (render ordinals 1,024 to 1,535, a new step,
/// its Applied at `k` 1,024, `q` 1,536) is rendered and presented only to 1,100 when the converter
/// restarts (a Locate): `[1,100, 1,536)` is discarded, so the Locate's cut Start lies at output
/// 1,536, the very application of that Applied. The interface must write one point for it.
///
/// Red at 32ae8134 plus the write ledger: the cut Start is held after the Applied (equal output,
/// inserted after it), the Applied writes the point, the Start ends the identity history
/// (`forget_run`) and writes it a second time.
#[test]
fn a_locates_cut_start_at_a_written_application_writes_one_point() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let w = t.track("audio", "W");
    let c = t.track("audio", "C");
    {
        let s = t.app.engine.session_mut();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        s.track_mut(c).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(LATENT));
    }
    for j in 0..40 {
        set_point(&mut t, w, 37 + 100 * j, OLD);
    }
    t.app.heard.seam = Some(crate::host::heard::Heard { position: 0, time: 0, approximate: false, playing: true, generation: 1, ordinal: Some(0) });
    mode(&mut t, &[w], "write");
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    t.still(1);
    let mut mix = Mix::new();
    mix.latent.store(512, Ordering::Relaxed);
    mix.eng.confirm_write_stamps(true);
    let ride = |t: &mut T, _: &Mix, k: i64| {
        t.app.run("mix.volume", json!({"tracks": [w.0], "db": -1.0 - (k / 512) as f32})).unwrap();
        t.still(1);
    };
    mix.callback(&mut t, 2, 512, ride);
    // The third block, presented to 1,100 when the converter restarts.
    ride(&mut t, &mix, mix.k);
    let s = t.app.engine.session_arc();
    mix.publish(Arc::clone(&s));
    let mut out = vec![vec![0.0f32; 512]; mix.eng.main_channels().max(2)];
    mix.eng.render_active(mix.k, 512, &mut out);
    mix.k += 512;
    mix.eng.presented_to(1_100);
    mix.eng.discard_unpresented();
    mix.eng.release_write_stamps();
    let mut v = Vec::new();
    mix.rx.drain(&mut v);
    for x in v {
        mix.got.push(x);
        t.app.auto.stamps.deliver(x);
    }
    t.still(1);
    mix.callback(&mut t, 4, 512, ride);
    // The play's end decides what still waits on its storage (step 4.7: the cut Start decides the
    // discarded gap before it and waits while the gap is resident in the padding's line).
    mix.eng.reset();
    mix.eng.release_write_stamps();
    let mut v = Vec::new();
    mix.rx.drain(&mut v);
    for x in v {
        mix.got.push(x);
        t.app.auto.stamps.deliver(x);
    }
    t.still(1);
    let reports: Vec<(StampKind, i64, i64, bool)> = mix.of(w).iter().map(|x| (x.kind, x.ordinal.get(), x.output.get(), x.unheard)).collect();
    let at_1024: Vec<_> = reports.iter().filter(|x| x.1 == 1_024 && !x.3).collect();
    assert!(
        at_1024.iter().any(|x| x.0 == StampKind::Applied) && at_1024.iter().any(|x| x.0 == StampKind::Start),
        "the scenario: a heard Applied and the Locate's cut Start at 1,024: {reports:?}"
    );
    let written: Vec<_> = t.app.auto.stamps.written.iter().filter(|(_, at)| *at == 1_024).collect();
    assert_eq!(written.len(), 1, "one point write at 1,024: {written:?}; reports {reports:?}");
    let points = t.points(w, &AutoParam::Volume);
    assert_eq!(points.iter().filter(|p| p.0 == 1_024).count(), 1, "one lane point at 1,024: {points:?}; reports {reports:?}");
}
