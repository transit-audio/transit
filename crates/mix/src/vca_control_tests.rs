//! The maintainer's VCA rulings of 2026-12-14 and 2026-12-22 (#818; ADR 0058 decision 6): a VCA's
//! Mute silences every member it controls, whatever their audio routing and whatever is soloed, and
//! an inactive VCA controls nothing. A VCA controls the tracks assigned to it and every
//! track inside a routing folder assigned to it (one level of assignment). Each test compares a
//! render with the same session where the tracks that must go quiet are muted by hand: at rest both
//! gates are exactly 0 or 1, so the two must be equal bit for bit.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::solo_tests::{LEN, aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use transit_model::{BusId, Insert, KeyFrom, KeySource, Tap};

pub(crate) fn group(s: &mut Session, name: &str, out: Route) -> (TrackId, BusId) {
    let (g, b) = aux(s, name, out);
    s.track_mut(g).unwrap().kind = TrackKind::Folder;
    (g, b)
}

pub(crate) fn join(s: &mut Session, t: TrackId, g: TrackId, b: BusId) {
    let tr = s.track_mut(t).unwrap();
    tr.folder = Some(g);
    tr.mixer.output = Route::Bus(b);
}

pub(crate) fn vca(s: &mut Session, name: &str, members: &[TrackId]) -> TrackId {
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some(name));
    for m in members {
        s.track_mut(*m).unwrap().mixer.vca = Some(v.0);
    }
    v
}

pub(crate) fn silent(what: &str, x: &[Vec<f32>]) {
    assert!(x.iter().flatten().all(|v| v.to_bits() == 0), "{what}: silence, got a peak of {}", peak(x));
}

/// Group `G` holds `A` (0.5), routed through G's bus, and `B` (0.125), routed straight to the main
/// mix with a pre-fader send to the aux `Q` outside G; `X` (0.25) is outside; G is on the VCA `V`.
pub(crate) fn scene() -> (Session, [TrackId; 6]) {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let (q, qb) = aux(&mut s, "Q", Route::Main);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    s.track_mut(b).unwrap().folder = Some(g);
    send(&mut s, b, 0, qb, true);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let v = vca(&mut s, "V", &[g]);
    (s, [v, g, a, b, x, q])
}

/// The ruling's first case: a VCA soloed and muted at once silences the member routed around its
/// group (and that member's pre-fader send), not only the group's own strip. Any other Solo that
/// would open the member (the group's, its own) loses to the VCA's Mute too. With nothing soloed the
/// Mute silences it as well (the ruling of 2026-12-22): only the track outside plays.
#[test]
fn a_vcas_mute_beats_every_solo_for_a_member_routed_around_its_group() {
    let (s, [v, g, a, b, x, q]) = scene();
    let outside = bounce(&with(&s, |s| mute(s, &[a, b, q])));
    assert!(peak(&outside) > 0.15, "X plays: {}", peak(&outside));
    same("V muted, nothing soloed", &bounce(&with(&s, |s| mute(s, &[v]))), &outside);
    for (what, soloed) in [("V soloed and muted", v), ("G soloed, V muted", g), ("B soloed, V muted", b)] {
        silent(
            what,
            &bounce(&with(&s, |s| {
                solo(s, &[soloed]);
                mute(s, &[v]);
            })),
        );
    }
    // Another track soloed: B is silent, solo-safe or not (solo-safe is no protection from a Mute).
    same(
        "X soloed, V muted",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            mute(s, &[v]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, b, q]))),
    );
    same(
        "X soloed, V muted, B solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            mute(s, &[v]);
            safe(s, &[b]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, b, q]))),
    );
    // Without the VCA's Mute, solo-safe keeps B in the mix beside X.
    same(
        "X soloed, B solo-safe, V not muted",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, &[b]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, q]))),
    );
}

/// Implied solo from another track's path does not open a member of a folder on a muted VCA: `X`
/// soloed sends to the aux `R`, a member of G whose output goes around G.
#[test]
fn implied_solo_does_not_open_a_member_of_a_folder_on_a_muted_vca() {
    let (mut s, [v, g, a, b, x, _]) = scene();
    let (r, rb) = aux(&mut s, "R", Route::Main);
    s.track_mut(r).unwrap().folder = Some(g);
    send(&mut s, x, 0, rb, false);
    let dry = bounce(&with(&s, |s| mute(s, &[a, b, r])));
    let wet = bounce(&with(&s, |s| solo(s, &[x])));
    assert!(peak(&wet) > peak(&dry) + 0.1, "R carries X's send when V is not muted: {} against {}", peak(&wet), peak(&dry));
    same(
        "X soloed, V muted",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            mute(s, &[v]);
        })),
        &dry,
    );
}

/// Nested folders: `G1` holds `G2`, which holds `M` (0.5, routed straight to the main mix) and `N`
/// (0.125, through G2). The VCA on either folder controls M.
#[test]
fn a_vca_on_an_outer_or_an_inner_folder_controls_a_nested_bypassing_member() {
    for on_outer in [true, false] {
        let mut s = Session::default();
        let (g1, b1) = group(&mut s, "G1", Route::Main);
        let (g2, b2) = group(&mut s, "G2", Route::Bus(b1));
        s.track_mut(g2).unwrap().folder = Some(g1);
        let m = dc(&mut s, "M", 0.5, Route::Main);
        s.track_mut(m).unwrap().folder = Some(g2);
        let n = dc(&mut s, "N", 0.125, Route::Main);
        join(&mut s, n, g2, b2);
        let x = dc(&mut s, "X", 0.25, Route::Main);
        let v = vca(&mut s, "V", &[if on_outer { g1 } else { g2 }]);
        let what = if on_outer { "on G1" } else { "on G2" };
        same(&format!("V {what} muted: X alone"), &bounce(&with(&s, |s| mute(s, &[v]))), &bounce(&with(&s, |s| mute(s, &[m, n]))));
        silent(
            &format!("V {what} soloed and muted"),
            &bounce(&with(&s, |s| {
                solo(s, &[v]);
                mute(s, &[v]);
            })),
        );
        same("V soloed: M, N and nothing else", &bounce(&with(&s, |s| solo(s, &[v]))), &bounce(&with(&s, |s| mute(s, &[x]))));
    }
}

/// Overlapping membership: `T` (0.5, routed around G) is on `V1` (at -6 dB) and inside G, which is
/// on `V2`; `A` (0.125) goes through G. Each VCA's Mute beats a Solo from the other; each Solo
/// alone plays T at V1's level.
#[test]
fn overlapping_vcas_each_mute_beats_the_others_solo() {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    let t = dc(&mut s, "T", 0.5, Route::Main);
    s.track_mut(t).unwrap().folder = Some(g);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let v1 = vca(&mut s, "V1", &[t]);
    s.track_mut(v1).unwrap().mixer.volume_db = -6.0;
    let v2 = vca(&mut s, "V2", &[g]);
    let both = |sv: TrackId, mv: TrackId| {
        bounce(&with(&s, |s| {
            solo(s, &[sv]);
            mute(s, &[mv]);
        }))
    };
    silent("V1 soloed, V2 muted", &both(v1, v2));
    same("V2 soloed, V1 muted: A through G", &both(v2, v1), &bounce(&with(&s, |s| mute(s, &[t, x]))));
    let alone = bounce(&with(&s, |s| mute(s, &[a, x])));
    assert!(peak(&alone) < 0.4 && peak(&alone) > 0.1, "T at V1's -6 dB: {}", peak(&alone));
    same("V1 soloed", &bounce(&with(&s, |s| solo(s, &[v1]))), &alone);
    same("V2 soloed", &bounce(&with(&s, |s| solo(s, &[v2]))), &bounce(&with(&s, |s| mute(s, &[x]))));
}

/// An inactive VCA controls nothing (ruling of 2026-12-14): `A` (on V directly, routed around G),
/// `G` (on V) with `B` through it, `X` outside. V at -6 dB, muted and soloed: deactivated, the mix
/// is the session with no VCA at all; each part of its configuration alone (level, Mute, Solo,
/// Solo and Mute) likewise. Reactivated, it is the session as it was.
#[test]
fn an_inactive_vca_controls_nothing_and_reactivated_controls_as_before() {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    s.track_mut(a).unwrap().folder = Some(g);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    join(&mut s, b, g, gb);
    dc(&mut s, "X", 0.25, Route::Main);
    let v = vca(&mut s, "V", &[a, g]);
    let free = bounce(&with(&s, |s| {
        for t in &mut s.tracks {
            t.mixer.vca = None;
        }
    }));
    type Edit = fn(&mut Track);
    let parts: [(&str, Edit); 4] = [
        ("level", |v| v.mixer.volume_db = -6.0),
        ("Mute", |v| v.mixer.mute = true),
        ("Solo", |v| v.mixer.solo = true),
        ("Solo and Mute", |v| {
            v.mixer.solo = true;
            v.mixer.mute = true;
        }),
    ];
    for (what, set) in parts {
        let on = with(&s, |s| set(s.track_mut(v).unwrap()));
        let heard = bounce(&on);
        assert!(
            heard.iter().flatten().zip(free.iter().flatten()).any(|(p, q)| p.to_bits() != q.to_bits()),
            "V's {what} changes the mix while active"
        );
        let off = with(&on, |s| s.track_mut(v).unwrap().inactive = true);
        same(&format!("V inactive, its {what}"), &bounce(&off), &free);
        same(&format!("V reactivated, its {what}"), &bounce(&with(&off, |s| s.track_mut(v).unwrap().inactive = false)), &heard);
    }
}

/// An inactive VCA's Volume lane moves no member; active again, it does as before.
#[test]
fn an_inactive_vcas_volume_lane_moves_no_member() {
    let mut s = Session::default();
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let free = bounce(&s);
    let v = vca(&mut s, "V", &[a]);
    let ride = crate::fader_tests::lane(AutoParam::Volume, &[(0, -6.0), (crate::solo_tests::LEN as Samples, -18.0)]);
    s.track_mut(v).unwrap().automation.push(ride);
    let heard = bounce(&s);
    assert!(peak(&heard) < 0.6 * peak(&free), "the lane rides A while V is active: {} against {}", peak(&heard), peak(&free));
    let off = with(&s, |s| s.track_mut(v).unwrap().inactive = true);
    same("V inactive, its Volume lane", &bounce(&off), &free);
    same("V reactivated, its Volume lane", &bounce(&with(&off, |s| s.track_mut(v).unwrap().inactive = false)), &heard);
}

/// A compressor that only a loud signal moves (threshold -20 dB, ratio 20), keyed by `from` after
/// its fader.
pub(crate) fn ducker(from: TrackId) -> Insert {
    let mut c = Insert::new("compressor");
    for p in transit_dsp::plugin_info("compressor").unwrap().params {
        c.params.insert(p.id.to_string(), p.default);
    }
    for (k, v) in [("threshold", -20.0), ("ratio", 20.0), ("attack", 0.5), ("release", 10.0), ("knee", 0.0)] {
        c.params.insert(k.into(), v);
    }
    c.key = Some(KeySource { from: KeyFrom::Track(from), tap: Tap::Post });
    c
}

/// `P` (0.5) with a compressor keyed by `K` (0.5, routed nowhere), K on the VCA `V`; P is panned hard
/// left, where the pan law is exactly unity, so the mix's left channel is P's strip at its fader.
fn keyed() -> (Session, [TrackId; 3]) {
    let mut s = Session::default();
    let k = dc(&mut s, "K", 0.5, Route::None);
    let p = dc(&mut s, "P", 0.5, Route::Main);
    let tr = s.track_mut(p).unwrap();
    tr.mixer.pan = vec![-1.0];
    tr.mixer.inserts[0] = Some(ducker(k));
    let v = vca(&mut s, "V", &[k]);
    (s, [v, k, p])
}

/// A track's print (freeze, Commit, Bounce in Place) as its one channel, and the live mix's left.
pub(crate) fn print_of(s: &Session, t: TrackId) -> Vec<Vec<f32>> {
    render_track_pre_fader(s, t, Range::new(0, LEN as Samples))
}

pub(crate) fn live_left(s: &Session) -> Vec<Vec<f32>> {
    let mut out = render_range(s, Range::new(0, LEN as Samples), 1024);
    out.truncate(1);
    out
}

/// A print's sidechain key is heard at the level it has live: the VCA on the key's track keeps its
/// level, its Volume lane and its Mute in the print; an inactive one applies nothing there either;
/// and a Solo on that VCA solos nothing in the print.
#[test]
fn a_print_hears_its_key_at_the_level_its_vca_gives_it() {
    let (s, [v, k, p]) = keyed();
    let plain = live_left(&s);
    type Edit = fn(&mut Track);
    let cases: [(&str, Edit); 3] = [
        ("at -10 dB", |v| v.mixer.volume_db = -10.0),
        ("muted", |v| v.mixer.mute = true),
        ("a Volume lane", |v| v.automation.push(crate::fader_tests::lane(AutoParam::Volume, &[(0, -3.0), (LEN as Samples, -18.0)]))),
    ];
    for (what, set) in cases {
        let on = with(&s, |s| set(s.track_mut(v).unwrap()));
        let live = live_left(&on);
        assert!(live[0].iter().zip(&plain[0]).any(|(a, b)| (a - b).abs() > 0.01), "V {what} changes how far P ducks live");
        same(&format!("V {what}"), &print_of(&on, p), &live);
        same(&format!("V {what} and soloed"), &print_of(&with(&on, |s| solo(s, &[v])), p), &live);
        let off = with(&on, |s| s.track_mut(v).unwrap().inactive = true);
        same(&format!("V {what}, inactive"), &print_of(&off, p), &plain);
        // P on the same VCA: its own VCA is live state, applied after the print; the key's stays.
        same(&format!("V {what}, P on V too"), &print_of(&with(&on, |s| s.track_mut(p).unwrap().mixer.vca = Some(v.0)), p), &live);
    }
    assert!(s.track(k).unwrap().mixer.vca.is_some(), "the session itself is not written");
}

/// A print holds its track at unity whatever its own VCA does: the VCA's level (and lane) applies
/// live to the printed audio, so a print that held it would apply it twice, and a muted VCA would
/// print silence.
#[test]
fn a_print_is_at_unity_whatever_the_printed_tracks_vca_does() {
    let mut s = Session::default();
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let want = print_of(&s, a);
    assert!(want[0].iter().all(|x| x.to_bits() == 0.5f32.to_bits()), "the clip at unity: {}", want[0][0]);
    let v = vca(&mut s, "V", &[a]);
    same("V at -10 dB", &print_of(&with(&s, |s| s.track_mut(v).unwrap().mixer.volume_db = -10.0), a), &want);
    same("V muted", &print_of(&with(&s, |s| mute(s, &[v])), a), &want);
    same("V soloed", &print_of(&with(&s, |s| solo(s, &[v])), a), &want);
    let ride = crate::fader_tests::lane(AutoParam::Volume, &[(0, -6.0), (LEN as Samples, -18.0)]);
    same("V's Volume lane", &print_of(&with(&s, |s| s.track_mut(v).unwrap().automation.push(ride)), a), &want);
}

/// The maintainer's ruling of 2026-12-22: "VCA mute takes precedence over solo-safe. Solo-safe is
/// protection against solo exclusion, not explicit muting." A solo-safe member routed around its
/// group is silent under the group's muted VCA (its pre-fader send too), with the VCA soloed as well
/// and with the member's own Solo on.
#[test]
fn a_vcas_mute_beats_solo_safe_for_a_member_routed_around_its_group() {
    let (s, [v, _, _, b, _, _]) = scene();
    silent(
        "V soloed and muted, B solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[v]);
            mute(s, &[v]);
            safe(s, &[b]);
        })),
    );
    silent(
        "V muted, B solo-safe with its own Solo on",
        &bounce(&with(&s, |s| {
            solo(s, &[b]);
            mute(s, &[v]);
            safe(s, &[b]);
        })),
    );
}

/// Overlapping membership with one of the two VCAs inactive: the inactive one applies nothing and the
/// other applies its Mute, Solo and level as if it were alone. `T` (0.5, routed around G) is on `V1`
/// (at -6 dB) and inside G, which is on `V2`; `A` (0.125) goes through G; `X` (0.25) is outside.
#[test]
fn an_inactive_vca_leaves_the_other_vca_of_the_same_member_in_control() {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    let t = dc(&mut s, "T", 0.5, Route::Main);
    s.track_mut(t).unwrap().folder = Some(g);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let v1 = vca(&mut s, "V1", &[t]);
    s.track_mut(v1).unwrap().mixer.volume_db = -6.0;
    let v2 = vca(&mut s, "V2", &[g]);
    let on = |soloed: &[TrackId], muted: &[TrackId], off: TrackId| {
        bounce(&with(&s, |s| {
            solo(s, soloed);
            mute(s, muted);
            s.track_mut(off).unwrap().inactive = true;
        }))
    };
    // The same session with V1's assignment gone and `muted` muted by hand.
    let without_v1 = |muted: &[TrackId]| {
        bounce(&with(&s, |s| {
            s.track_mut(t).unwrap().mixer.vca = None;
            mute(s, muted);
        }))
    };
    let with_v1 = |muted: &[TrackId]| bounce(&with(&s, |s| mute(s, muted)));
    // V1 inactive, V2 in control.
    silent("V1 inactive, V2 soloed and muted", &on(&[v2], &[v2], v1));
    same("V1 inactive and muted, V2 soloed", &on(&[v2], &[v1], v1), &without_v1(&[x]));
    same("V1 inactive and soloed, V2 muted: nothing is soloed", &on(&[v1], &[v2], v1), &without_v1(&[a, t]));
    // V2 inactive, V1 in control.
    silent("V2 inactive, V1 soloed and muted", &on(&[v1], &[v1], v2));
    same("V2 inactive and muted, V1 soloed", &on(&[v1], &[v2], v2), &with_v1(&[a, x]));
    same("V2 inactive and soloed, V1 muted: nothing is soloed", &on(&[v2], &[v1], v2), &with_v1(&[t]));
}

/// The mix and the external MIDI output give one answer to one question, is this member silenced,
/// over the whole table: its own Mute, its group's Mute, its VCA's Mute and Solo, its own Solo,
/// its group's Solo, another track's Solo, its own solo-safe and its group's, the VCA active or not, the
/// VCA on the member or on its group, the member routed through the group or around it, the group active
/// or not: all 8,192 rows, each a plan of its own, in eight tests of 1,024. The rule
/// (the maintainer's rulings of 2026-12-14 and 2026-12-22; ADR 0058 decision 6), with no exception on
/// either path and no part for routing:
/// - any Mute that reaches the member silences it: its own, its active VCA's, its active group's, that
///   group's active VCA's; no Solo and no solo-safe opens it;
/// - otherwise, while a solo is in force, it is heard when it is soloed (itself, its active group, or a VCA
///   on it or on its active group) or solo-safe (itself, or its active group), and silent when it is neither;
/// - otherwise it is heard.
///
/// An inactive group controls nothing and carries no audio: a member routed through it has nowhere to
/// play in the mix, which is its routing and no Mute, so on those rows the mix is silent whatever the
/// rule says.
mod the_mix_and_the_external_output_agree_on_what_silences_a_member {
    use super::agree_on_the_rows;

    #[test]
    fn part_1_of_8() {
        agree_on_the_rows(0..1_024);
    }

    #[test]
    fn part_2_of_8() {
        agree_on_the_rows(1_024..2_048);
    }

    #[test]
    fn part_3_of_8() {
        agree_on_the_rows(2_048..3_072);
    }

    #[test]
    fn part_4_of_8() {
        agree_on_the_rows(3_072..4_096);
    }

    #[test]
    fn part_5_of_8() {
        agree_on_the_rows(4_096..5_120);
    }

    #[test]
    fn part_6_of_8() {
        agree_on_the_rows(5_120..6_144);
    }

    #[test]
    fn part_7_of_8() {
        agree_on_the_rows(6_144..7_168);
    }

    #[test]
    fn part_8_of_8() {
        agree_on_the_rows(7_168..8_192);
    }
}

/// The rows `bits` names of [`the_mix_and_the_external_output_agree_on_what_silences_a_member`].
fn agree_on_the_rows(rows: std::ops::Range<u32>) {
    let mut rig = crate::tests::PlanRig::new(512);
    rig.eng.serial = true;
    for bits in rows {
        let on = |i: u32| (bits >> i) & 1 == 1;
        let [own_mute, group_mute, vca_mute, vca_solo, own_solo] = [on(0), on(1), on(2), on(3), on(4)];
        let [other_solo, solo_safe, active, on_group, around] = [on(5), on(6), on(7), on(8), on(9)];
        let [group_safe, group_active, group_solo] = [on(10), !on(11), on(12)];
        let mut s = Session::default();
        let (g, gb) = group(&mut s, "G", Route::Main);
        let b = dc(&mut s, "B", 0.5, Route::Main);
        join(&mut s, b, g, gb);
        let x = dc(&mut s, "X", 0.25, Route::Main);
        let v = vca(&mut s, "V", &[if on_group { g } else { b }]);
        let member = s.track_mut(b).unwrap();
        if around {
            member.mixer.output = Route::Main;
        }
        member.mixer.mute = own_mute;
        member.mixer.solo = own_solo;
        member.mixer.solo_safe = solo_safe;
        let header = s.track_mut(g).unwrap();
        header.mixer.mute = group_mute;
        header.mixer.solo_safe = group_safe;
        header.mixer.solo = group_solo;
        header.inactive = !group_active;
        s.track_mut(x).unwrap().mixer.solo = other_solo;
        let master = s.track_mut(v).unwrap();
        master.mixer.mute = vca_mute;
        master.mixer.solo = vca_solo;
        master.inactive = !active;
        let what = format!(
            "own mute {own_mute}, group mute {group_mute}, VCA mute {vca_mute}, VCA solo {vca_solo}, own solo {own_solo}, \
             other solo {other_solo}, solo-safe {solo_safe}, VCA active {active}, VCA on the group {on_group}, around the group {around}, \
             group solo-safe {group_safe}, group active {group_active}, group solo {group_solo}"
        );
        // The rule, written out from the record.
        let (vca_mute, vca_solo) = (vca_mute && active, vca_solo && active);
        let group_solo = group_solo && group_active;
        let any = own_solo || other_solo || vca_solo || group_solo;
        // An inactive group passes nothing on, its own controls or its VCA's.
        let reaches = !on_group || group_active;
        let muted = own_mute || (group_mute && group_active) || (vca_mute && reaches);
        let excluded = any && !(own_solo || group_solo || (vca_solo && reaches) || solo_safe || (group_safe && group_active));
        let silenced = muted || excluded;
        assert_eq!(any_solo(&s), any, "a solo is in force: {what}");
        assert_eq!(external_silent(&s, s.track(b).unwrap(), any), silenced, "hardware: {what}");
        // The gates move over 240 samples, so the block's last sample is at rest. B alone is at
        // 0.354 (the pan law's -3 dB), X alone at 0.177.
        rig.publish(&s);
        let level = rig.render(0)[0][511];
        let carried = around || group_active;
        assert_eq!(level < 0.3, silenced || !carried, "the mix: {what} (level {level})");
    }
}
