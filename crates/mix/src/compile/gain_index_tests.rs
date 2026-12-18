//! The plan's group indexes (ADR 0058, slice G1a; record test 11a's index part): admitted against the
//! prepared-plan limit before anything is allocated, a refusal leaving the active plan rendering, and
//! an index held for every mixer gain lane and clip envelope the plan reads.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::plan_tests::{Rig, audio_session, factory};
use transit_model::gain_lane::build_group_index;
use transit_model::{AutoParam, AutomationPoint};

/// The record's example: a clip envelope of 100,000 points.
fn with_envelope(mut s: Session, track: TrackId, points: i64) -> Session {
    let clip = &mut s.track_mut(track).unwrap().playlist_mut().unwrap().clips[0];
    clip.gain_env = (0..points).map(|i| (i, -6.0)).collect();
    s
}

/// The prepared bytes `s` needs, as the first (smallest-delay) measure reports them.
fn need(s: &Session) -> usize {
    let limits = PlanLimits { prepared_bytes: 0, ..PlanLimits::default() };
    match crate::compile::measure(s, &limits, 256, &|_, _| 0, &|_, _| 0, 0) {
        Err(CompileError::ResourceLimit { what: "prepared_bytes", need, .. }) => need,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_100_000_point_envelope_admits_400_000_bytes_of_index() {
    let (base, a, _) = audio_session();
    let big = with_envelope(base.clone(), a, 100_000);
    assert_eq!(bytes(&base).unwrap(), 0, "no lane and no envelope: no index");
    assert_eq!(bytes(&big).unwrap(), 400_000 + size_of::<IndexEntry>(), "4 bytes a point, plus the index's entry");
    assert_eq!(need(&big) - need(&base), 400_000 + size_of::<IndexEntry>(), "counted in measure");
}

#[test]
fn a_plan_refused_for_its_indexes_allocates_nothing_and_leaves_the_active_plan_rendering() {
    let (base, a, _) = audio_session();
    let big = with_envelope(base.clone(), a, 100_000);

    // The reference: the active plan rendering on, undisturbed.
    let mut reference = Rig::new();
    assert_eq!(reference.publish(&base), Adoption::Adopted);
    let want: Vec<u32> = reference.render(8).iter().map(|x| x.to_bits()).collect();

    let mut rig = Rig::new();
    assert_eq!(rig.publish(&base), Adoption::Adopted);
    let mut got = rig.render(4);
    // A compile against the active plan, measured: its result and what it allocated. (Its need is
    // smaller than a fresh compiler's: strips that keep their live delay lines count none.)
    let attempt = |rig: &mut Rig, s: &Session| {
        rig.issued += 1;
        let (active, next) = (rig.comp.active(), PlanGeneration::from_raw(rig.issued));
        let mut make = factory(&rig.log);
        let session = Arc::new(s.clone());
        transit_rt::testing::measure(|| rig.comp.compile(Arc::clone(&session), active, next, &mut make))
    };
    let need_of = |rig: &mut Rig, s: &Session| {
        rig.comp.limits.prepared_bytes = 1;
        match attempt(rig, s).0 {
            Err(CompileError::ResourceLimit { what: "prepared_bytes", need, .. }) => need,
            other => panic!("{other:?}"),
        }
    };
    let need_big = need_of(&mut rig, &big);
    assert_eq!(need_big - need_of(&mut rig, &base), 400_000 + size_of::<IndexEntry>());

    // One byte short of the plan with the envelope: refused before anything is allocated.
    rig.comp.limits.prepared_bytes = need_big - 1;
    let (r, stats) = attempt(&mut rig, &big);
    match r {
        Err(CompileError::ResourceLimit { what: "prepared_bytes", need, limit }) => assert_eq!((need, limit), (need_big, need_big - 1)),
        other => panic!("{other:?}"),
    }
    assert_eq!(stats.allocs, 0, "refused before anything was allocated");
    got.extend(rig.render(4));
    let got: Vec<u32> = got.iter().map(|x| x.to_bits()).collect();
    assert_eq!(got, want, "the active plan keeps rendering, bit for bit");

    // Exactly at the limit: admitted, with the envelope's index in the plan.
    rig.comp.limits.prepared_bytes = need_big;
    let mut env = rig.compile(&big);
    let clip = big.track(a).unwrap().clips()[0].clone();
    assert_eq!(env.plan().gain_indexes.envelope(a, clip.id), Some(&*build_group_index(&clip.gain_env).unwrap()));
    assert_eq!(rig.eng.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
}

fn points(pts: &[(i64, f32)]) -> Vec<AutomationPoint> {
    pts.iter().map(|&(at, value)| AutomationPoint { at, value }).collect()
}

#[test]
fn every_mixer_gain_lane_and_clip_envelope_gets_its_index_and_device_lanes_get_none() {
    let (mut s, a, b) = audio_session();
    let groups = points(&[(0, 0.0), (64, -6.0), (64, -12.0), (64, -3.0), (128, 0.0)]);
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let device = AutoParam::Plugin { slot: 0, param: "gain".into() };
    {
        let t = s.track_mut(a).unwrap();
        for p in [
            AutoParam::Volume,
            trim,
            AutoParam::Pan(0),
            AutoParam::Mute,
            AutoParam::SendLevel(0),
            AutoParam::SendPan(1),
            AutoParam::SendMute(2),
            device,
        ] {
            t.lane_mut(&p).points = groups.clone();
        }
        t.lane_mut(&AutoParam::Pan(1)); // a mixer lane with no points: nothing to index
        t.playlist_mut().unwrap().clips[0].gain_env = vec![(0, 0.0), (10, -6.0), (10, 0.0), (20, -3.0)];
    }
    s.track_mut(b).unwrap().lane_mut(&AutoParam::Volume).points = points(&[(5, -1.0)]);
    let mut rig = Rig::new();
    let env = rig.compile(&s);
    let check = |env: &PlanEnvelope, s: &Session| {
        let ix = &env.plan().gain_indexes;
        let mut counted = 0;
        for t in &s.tracks {
            for (i, l) in t.automation.iter().enumerate() {
                let want = (l.param.is_mixer_gain() && !l.points.is_empty()).then(|| build_group_index(&l.points).unwrap());
                assert_eq!(ix.lane(t.id, i), want.as_deref(), "{:?} on {:?}", l.param, t.id);
                counted += usize::from(want.is_some());
            }
            for c in t.clips() {
                let want = (!c.gain_env.is_empty()).then(|| build_group_index(&c.gain_env).unwrap());
                assert_eq!(ix.envelope(t.id, c.id), want.as_deref());
                counted += usize::from(want.is_some());
            }
        }
        assert_eq!(ix.entries.len(), counted);
        // What was allocated is what measure counted.
        assert_eq!(bytes(s).unwrap(), ix.data.len() * size_of::<u32>() + ix.entries.len() * size_of::<IndexEntry>());
    };
    check(&env, &s);
    assert_eq!(env.plan().gain_indexes.lane(a, 0).unwrap(), &[0, 3, 3, 3, 4], "the group at 64 ends at its third point");
    let mut env = env;
    assert_eq!(rig.eng.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);

    // A lane edit alone publishes no tables, and its plan still carries fresh indexes.
    let mut s2 = s.clone();
    s2.track_mut(a).unwrap().lane_mut(&AutoParam::Volume).points = points(&[(0, 0.0), (7, -1.0), (7, -2.0)]);
    let env = rig.compile(&s2);
    assert!(!env.plan().is_structural());
    check(&env, &s2);
    rig.comp.reclaim(env);
}

#[test]
fn an_unsorted_clip_envelope_gets_no_index_and_the_plan_still_compiles() {
    let (mut s, a, _) = audio_session();
    s.track_mut(a).unwrap().lane_mut(&AutoParam::Volume).points = points(&[(0, 0.0), (64, -6.0)]);
    let clip = {
        let c = &mut s.track_mut(a).unwrap().playlist_mut().unwrap().clips[0];
        c.gain_env = vec![(100, -6.0), (10, 0.0), (50, -3.0)];
        c.id
    };
    let mut rig = Rig::new();
    let env = rig.compile(&s);
    let ix = &env.plan().gain_indexes;
    assert_eq!(ix.envelope(a, clip), None, "no meaningless index for an unsorted envelope");
    assert!(ix.lane(a, 0).is_some(), "the sorted lane keeps its index");
    // Counted conservatively: the unsorted envelope's bytes were admitted, though not allocated.
    assert!(bytes(&s).unwrap() >= ix.data.len() * size_of::<u32>() + ix.entries.len() * size_of::<IndexEntry>());
    rig.comp.reclaim(env);
}

/// ADR 0058 slice G1 (test 11a): every strip's count holds the fader's two `f64` curves (its level and
/// its gate, a block each), and the plan's count holds each track's resolved fader lanes.
#[test]
fn the_fader_curves_and_the_track_table_are_counted() {
    use crate::compile::strip_bytes;
    let per_sample = strip_bytes(1, 257, 0, 0, 0).unwrap() - strip_bytes(1, 256, 0, 0, 0).unwrap();
    assert_eq!(per_sample, 4 * size_of::<f32>() + size_of::<f32>() + 2 * size_of::<f64>(), "four f32 buffers, the scratch and two f64 curves");
    let (s, _, _) = audio_session();
    assert_eq!(track_bytes(&s).unwrap(), s.tracks.len() * size_of::<TrackGain>() + 2 * size_of::<usize>());
}

/// ADR 0058 slice G1 (test 11a): a session whose new storage (a strip with its fader curves, the track
/// table) exceeds the prepared-plan limit is refused before anything is allocated, the active plan
/// rendering on bit for bit; exactly at the limit it is admitted, its curves a block long.
#[test]
fn a_plan_refused_for_a_new_strips_curves_allocates_nothing_and_leaves_the_active_plan_rendering() {
    let (base, _, _) = audio_session();
    let mut more = base.clone();
    let c = more.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let tr = more.track_mut(c).unwrap();
    tr.automation.push(transit_model::AutomationLane { param: AutoParam::Volume, points: points(&[(0, 0.0), (100, -6.0)]), enabled: true });

    let mut reference = Rig::new();
    assert_eq!(reference.publish(&base), Adoption::Adopted);
    let want: Vec<u32> = reference.render(8).iter().map(|x| x.to_bits()).collect();

    let mut rig = Rig::new();
    assert_eq!(rig.publish(&base), Adoption::Adopted);
    let mut got = rig.render(4);
    let attempt = |rig: &mut Rig, s: &Session| {
        rig.issued += 1;
        let (active, next) = (rig.comp.active(), PlanGeneration::from_raw(rig.issued));
        let mut make = factory(&rig.log);
        let session = Arc::new(s.clone());
        transit_rt::testing::measure(|| rig.comp.compile(Arc::clone(&session), active, next, &mut make))
    };
    rig.comp.limits.prepared_bytes = 1;
    let need = match attempt(&mut rig, &more).0 {
        Err(CompileError::ResourceLimit { what: "prepared_bytes", need, .. }) => need,
        other => panic!("{other:?}"),
    };
    rig.comp.limits.prepared_bytes = need - 1;
    let (r, stats) = attempt(&mut rig, &more);
    assert!(matches!(r, Err(CompileError::ResourceLimit { what: "prepared_bytes", .. })), "{r:?}");
    assert_eq!(stats.allocs, 0, "refused before anything was allocated");
    got.extend(rig.render(4));
    assert_eq!(got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), want, "the active plan keeps rendering, bit for bit");

    rig.comp.limits.prepared_bytes = need;
    let mut env = rig.compile(&more);
    let tables = env.plan().tables.as_ref().unwrap();
    assert!(tables.strips.iter().all(|st| st.level.len() == crate::plan_tests::BLOCK && st.gate.len() == crate::plan_tests::BLOCK));
    let ti = more.tracks.iter().position(|t| t.id == c).unwrap();
    assert_eq!(env.plan().gain_indexes.track(ti).and_then(|g| g.volume).map(|v| v.lane), Some(0), "the new track's Volume lane, resolved");
    assert_eq!(rig.eng.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
}

/// ADR 0058 slice G1 (the G1a review's first point): adoption swaps the plan's group indexes and
/// resolved fader lanes into the active plan together with the session, on the first adoption, on a
/// session-only plan and on a structural one, so the audio thread reads the table built from its own
/// session and the displaced table returns in the envelope, its last owner, to be freed there.
#[test]
fn adoption_swaps_the_gain_table_together_with_the_session() {
    let (s, a, _) = audio_session();
    let mut session_only = s.clone();
    session_only.track_mut(a).unwrap().mixer.volume_db = -3.0;
    let mut structural = session_only.clone();
    structural.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut rig = Rig::new();
    for (what, s) in [("first adoption", &s), ("session-only plan", &session_only), ("structural plan", &structural)] {
        let active = |rig: &Rig| {
            let p = rig.eng.plan.as_deref().unwrap();
            (Arc::as_ptr(&p.gain_indexes), Arc::as_ptr(&p.session))
        };
        let (old_table, old_session) = active(&rig);
        let mut env = rig.compile(s);
        let (new_table, new_session) = (Arc::as_ptr(&env.plan().gain_indexes), Arc::as_ptr(&env.plan().session));
        assert_eq!(env.plan().tables.is_some(), what != "session-only plan", "{what}: the kind of plan");
        assert_eq!(rig.eng.adopt_plan(&mut env), Adoption::Adopted);
        assert_eq!(active(&rig), (new_table, new_session), "{what}: the plan's table and session are active together");
        assert_eq!(
            (Arc::as_ptr(&env.plan().gain_indexes), Arc::as_ptr(&env.plan().session)),
            (old_table, old_session),
            "{what}: both displaced into the envelope"
        );
        assert_eq!(Arc::strong_count(&env.plan().gain_indexes), 1, "{what}: the envelope is the displaced table's last owner");
        let ti = s.tracks.iter().position(|t| t.id == a).unwrap();
        assert!(rig.eng.plan.as_deref().unwrap().gain_indexes.track(ti).is_some(), "{what}: the active table covers the active session");
        rig.comp.reclaim(env);
    }
}

/// ADR 0058 slice G2 (test 11a): every strip's count holds the summing stages' scratch chunk beside
/// the fader curves (its send state is fixed storage in the strip, counted with it), and the track
/// table holds each track's Mute, Pan and send lanes. A session whose new storage (a strip with its
/// scratch and send state, the new lanes' indexes) exceeds the prepared-plan limit is refused before
/// anything is allocated, the active plan rendering on bit for bit; exactly at the limit it is
/// admitted, its lanes resolved and its scratch in place.
#[test]
fn a_plan_refused_for_its_send_storage_allocates_nothing_and_leaves_the_active_plan_rendering() {
    use crate::compile::strip_bytes;
    assert_eq!(
        strip_bytes(1, 256, 0, 0, 0).unwrap(),
        256 * (5 * size_of::<f32>() + 2 * size_of::<f64>())
            + size_of::<crate::matrix::Chunk>()
            + size_of::<crate::hand::HandRamps>()
            + crate::write_observe::BYTES
            + size_of::<Strip>()
            + StripMeter::CHANNEL_BYTES,
        "four f32 buffers, the scratch, two f64 curves, the summing chunk, the hand ramps (G4), the write observation (#614) and the strip itself"
    );
    let (base, a, _) = audio_session();
    let mut more = base.clone();
    let bus = more.add_bus("Send", ChannelFormat::Stereo);
    let c = more.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tr = more.track_mut(c).unwrap();
    tr.mixer.sends[3] = Some(transit_model::SendSlot::new(Route::Bus(bus)));
    for p in [AutoParam::SendLevel(3), AutoParam::SendPan(3), AutoParam::SendMute(3), AutoParam::Mute, AutoParam::Pan(0)] {
        tr.automation.push(transit_model::AutomationLane { param: p, points: points(&[(0, 0.0), (100, 1.0), (100, 0.0)]), enabled: true });
    }

    let mut reference = Rig::new();
    assert_eq!(reference.publish(&base), Adoption::Adopted);
    let want: Vec<u32> = reference.render(8).iter().map(|x| x.to_bits()).collect();
    let mut rig = Rig::new();
    assert_eq!(rig.publish(&base), Adoption::Adopted);
    let mut got = rig.render(4);
    let attempt = |rig: &mut Rig, s: &Session| {
        rig.issued += 1;
        let (active, next) = (rig.comp.active(), PlanGeneration::from_raw(rig.issued));
        let mut make = factory(&rig.log);
        let session = Arc::new(s.clone());
        transit_rt::testing::measure(|| rig.comp.compile(Arc::clone(&session), active, next, &mut make))
    };
    rig.comp.limits.prepared_bytes = 1;
    let need = match attempt(&mut rig, &more).0 {
        Err(CompileError::ResourceLimit { what: "prepared_bytes", need, .. }) => need,
        other => panic!("{other:?}"),
    };
    rig.comp.limits.prepared_bytes = need - 1;
    let (r, stats) = attempt(&mut rig, &more);
    assert!(matches!(r, Err(CompileError::ResourceLimit { what: "prepared_bytes", .. })), "{r:?}");
    assert_eq!(stats.allocs, 0, "refused before anything was allocated");
    got.extend(rig.render(4));
    assert_eq!(got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), want, "the active plan keeps rendering, bit for bit");

    rig.comp.limits.prepared_bytes = need;
    let mut env = rig.compile(&more);
    let tables = env.plan().tables.as_ref().unwrap();
    assert!(tables.strips.iter().all(|st| st.chunk.len() == 1), "every strip has its summing scratch");
    let ti = more.tracks.iter().position(|t| t.id == c).unwrap();
    let g = *env.plan().gain_indexes.track(ti).unwrap();
    let lane = |l: Option<LaneIx>| l.map(|x| (x.lane, x.index.is_some()));
    assert_eq!(
        [lane(g.sends[3].level), lane(g.sends[3].pan), lane(g.sends[3].mute), lane(g.mute), lane(g.pan[0])],
        [Some((0, true)), Some((1, true)), Some((2, true)), Some((3, true)), Some((4, true))],
        "the new track's lanes, resolved with their indexes"
    );
    assert_eq!(lane(g.sends[0].level), None);
    let ai = more.tracks.iter().position(|t| t.id == a).unwrap();
    assert_eq!(env.plan().gain_indexes.track(ai).unwrap().mute, None, "a track without the lane resolves none");
    assert_eq!(rig.eng.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
}
