//! The fader stage of an aux or a group reads its lanes at the audio it was drawn against (ADR
//! 0058, amendment 2026-12-10, #614, P.5's `in` term; P.14.8's aux row for the fader stage, review
//! of installment A1, request 2): an aux fed by a send from a latent track, a group with a latent
//! member, a latent insert on the aux itself, and two auxes in a row, at the maintainer's block
//! sizes and latencies, delay compensation on and off. The expectation is the closed form in
//! `support/aux_lanes.rs`, from the fixtures' delays only.
//!
//! The playback-equals-bounce matrix (P.17) cannot see a wrong `in`: both renders share it. Here,
//! with `in` read as 0, every aux and group step lands `in` samples early on the audio before it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/latent_automation.rs"]
mod fixture;

#[path = "support/aux_lanes.rs"]
mod aux;

use aux::{Kind, played, scene};

/// The maintainer's block sizes (P.17).
const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];
/// No latency, a small odd one, one larger than a block (1, 32, 97 and 512), one larger than the
/// largest block.
const LATENCIES: [usize; 4] = [0, 37, 600, 1_500];

/// Every latency and block size, delay compensation on and off, for the scene `kind`.
fn lands(kind: Kind) {
    for compensation in [true, false] {
        for latency in LATENCIES {
            let sc = scene(kind, latency, compensation);
            for block in BLOCKS {
                let (out, mix_latency) = played(&sc.session, block);
                let what = format!("{kind:?}, latency {latency}, block {block}, compensation {compensation}");
                if compensation {
                    assert_eq!(mix_latency, sc.latency(), "{what}: the main mix's latency is the longest path");
                }
                sc.check(&out, compensation, &what);
            }
        }
    }
}

/// An aux fed by a post-fader send from a latent track: the aux's Volume and Mute lanes act on the
/// impulse that left the source at their positions. Fails with the aux's input arrival left out of
/// `Δ_f` (the steps land the track's latency early).
#[test]
fn an_aux_fed_by_a_latent_send_lands_its_fader_lanes_on_its_audio() {
    lands(Kind::SendToAux);
}

/// A group with a latent member and a member without latency: the group's lanes act on each
/// member's impulse at its own source position (the member without latency is aligned to the
/// latent one). Fails with the group's input arrival left out.
#[test]
fn a_group_with_a_latent_member_lands_its_fader_lanes_on_its_audio() {
    lands(Kind::Group);
}

/// A latent insert on the aux itself, fed by a track with 311 samples of latency: `Δ_f` is the
/// arrival plus the aux's own latency. Fails with either term left out.
#[test]
fn a_latent_aux_lands_its_fader_lanes_on_its_audio() {
    lands(Kind::LatentAux);
}

/// Two auxes in a row behind a latent track, the first with 53 samples of latency: the second's
/// input arrival carries the first's whole chain. Fails with the arrival left out.
#[test]
fn nested_auxes_land_their_fader_lanes_on_their_audio() {
    lands(Kind::Nested);
}
