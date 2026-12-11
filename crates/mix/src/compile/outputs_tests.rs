//! ADR 0068 decision 2.2 in the plan compiler: a taken output's storage is admitted at the limit and
//! refused one byte short, before anything is allocated; a parked route costs nothing.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::outputs_tests::{MultiOut, Seen, scene};
use crate::tests::PlanRig;

/// Decision 2.2: the plan's storage measure counts each taken output before anything is allocated
/// (its source's buffer, its bus and the receiving aux's reading of it), refuses it one byte short
/// and admits it at the limit; a parked route costs nothing.
#[test]
fn the_plan_admits_a_taken_output_at_the_limit_and_not_one_byte_short() {
    let (mut s, src, rs) = scene();
    for r in &rs[1..] {
        s.track_mut(*r).unwrap().audio_from = None;
    }
    let mut parked = s.clone();
    parked.track_mut(rs[0]).unwrap().audio_from.as_mut().unwrap().parked = true;
    let mut rig = PlanRig::new(256).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default()));
    let need_of = |rig: &mut PlanRig, s: &Session| {
        rig.comp.limits.prepared_bytes = 1;
        rig.issued += 1;
        let (active, next) = (rig.comp.active(), PlanGeneration::from_raw(rig.issued));
        match rig.comp.compile(Arc::new(s.clone()), active, next, &mut |_: &InstanceSpec, _: SlotGen| None) {
            Err(CompileError::ResourceLimit { what: "prepared_bytes", need, .. }) => need,
            other => panic!("{:?}", other.map(|_| ())),
        }
    };
    let (with, without) = (need_of(&mut rig, &s), need_of(&mut rig, &parked));
    let ch = 1usize;
    let buffer = ch * 256 * size_of::<f32>();
    let tap = buffer + size_of::<(transit_dsp::OutputTap, BusId)>() + ch * size_of::<Vec<f32>>();
    let bus = buffer + size_of::<(BusId, BusBuf)>();
    let reader = buffer + size_of::<(usize, Option<(BusId, BusBuf)>)>() + ch * size_of::<Vec<f32>>();
    assert_eq!(with - without, tap + bus + reader, "the taken output's three buffers, nothing for a parked route");
    rig.comp.limits.prepared_bytes = with - 1;
    rig.issued += 1;
    let (active, next) = (rig.comp.active(), PlanGeneration::from_raw(rig.issued));
    let refused = rig.comp.compile(Arc::new(s.clone()), active, next, &mut |_: &InstanceSpec, _: SlotGen| None);
    assert!(matches!(refused, Err(CompileError::ResourceLimit { what: "prepared_bytes", .. })));
    rig.comp.limits.prepared_bytes = with;
    rig.publish(&s);
}
