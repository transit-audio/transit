//! The host's reading of the heard record (ADR 0072 rules 2.12 and 2.13): the newest record, the
//! compensation it was computed with, and the tempo map of the plan it names, read from the device
//! open's map book as one more reader of it.

use super::Player;
#[cfg(feature = "test-hooks")]
use crate::heard::HeardPublication;
use crate::heard::HeardReading;
use crate::plan_bridge::{MapBook, MapWatermark};
use std::sync::Arc;
use transit_mix::PlanGeneration;

/// The heard reader's place in the open's map book (rule 2.13): the book, and the reader's
/// watermark, taken when the book is made, before any sync worker binds (`None` when every slot was
/// held: the book then keeps for this reader by issue order only, ADR 0066 known defect (h)).
pub(super) struct HeardMaps {
    pub(super) book: Arc<MapBook>,
    pub(super) mark: Option<MapWatermark>,
}

impl HeardMaps {
    /// The heard reader of `book`, its watermark set at the plan the control side last named.
    pub(super) fn watch(book: &Arc<MapBook>) -> Self {
        HeardMaps { mark: book.watch(), book: Arc::clone(book) }
    }
}

impl Player {
    /// The newest heard record with what the host converts and shows it with (rules 2.12, 2.13):
    /// read once per step. The map of the plan the record names is taken from the book, and the
    /// reader's watermark is raised to that plan, so the book keeps every map a later record can
    /// name (records name plans in nondecreasing generation). `None` without an open output.
    pub fn heard_reading(&self) -> Option<HeardReading> {
        let publication = self.heard_publication()?;
        let record = publication.record;
        let compensation = publication.ring.entries().last().map_or(0, |entry| entry.latency);
        let map = self.heard_maps.as_ref().and_then(|maps| {
            let plan = PlanGeneration::from_raw(record.plan);
            let map = maps.book.get(plan)?;
            if let Some(mark) = &maps.mark {
                mark.consumed(plan);
            }
            Some(map)
        });
        Some(HeardReading { record, compensation, map })
    }

    /// Tests: the host reads `publication` as the newest heard record from now on, in place of
    /// what the callback publishes (the callback's writes go to a buffer no one reads), and, when
    /// `map` is given, the record's plan is in the map book with that map. A scripted record, so
    /// the heard and render positions can differ by any amount at any moment.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn script_heard_for_test(&self, publication: HeardPublication, map: Option<Arc<transit_time::TempoMap>>) {
        let (_input, output) = triple_buffer::triple_buffer(&publication);
        *self.heard.borrow_mut() = Some(output);
        if let (Some(maps), Some(map)) = (&self.heard_maps, map) {
            let plan = PlanGeneration::from_raw(publication.record.plan);
            maps.book.issue(plan, map, plan);
        }
    }

    /// Tests: the plan the map book holds newest, which a scripted record names to be converted
    /// through the session's own map.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn heard_newest_plan_for_test(&self) -> Option<u64> {
        self.heard_maps.as_ref().and_then(|maps| maps.book.newest()).map(|(plan, _)| plan.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rule 2.13: the heard reader holds a watermark, so the book keeps the map of the plan a
    /// record names while up to `MAP_BOOK_BOUND` (64) plans are issued after it, and a 65th
    /// evicts it (the reading then has no map, and the host holds). Base: no heard reader of the
    /// book (H1). Negative control: `HeardMaps::watch` taking no watermark (`mark: None`): the map
    /// of plan 1 is evicted after `MAP_BOOK` (8) issues and the first assertion fails.
    #[test]
    fn the_heard_reader_keeps_the_map_of_the_plan_its_record_names() {
        let book = Arc::new(MapBook::default());
        let maps = HeardMaps::watch(&book);
        let map = Arc::new(transit_time::TempoMap::default());
        let issue = |plan: u64| book.issue(PlanGeneration::from_raw(plan), Arc::clone(&map), PlanGeneration::from_raw(plan));
        issue(1);
        // As `heard_reading` does: the watermark, when the reader holds one, is raised to the plan read.
        if let Some(mark) = &maps.mark {
            mark.consumed(PlanGeneration::from_raw(1));
        }
        (2..=65).for_each(issue);
        assert!(maps.book.get(PlanGeneration::from_raw(1)).is_some(), "64 plans issued after it: kept for the heard reader");
        issue(66);
        assert!(maps.book.get(PlanGeneration::from_raw(1)).is_none(), "65 plans issued inside one heard window: the map is gone");
    }
}
