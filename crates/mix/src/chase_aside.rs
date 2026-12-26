//! A reading of a port's values cut short by a loop shorter than it (ADR 0071 C2, #888). Begun anew at
//! every wrap it would never end: the port's state would never go, and what waits for that state would
//! wait until the loop is left. The values in force at one position are the same in every lap, so the
//! reading is set aside and goes on where it stood when playback comes round to the position again, as a
//! reading goes on over blocks. An edit adopted since, another jump or a tempo re-anchor drops it.

use super::*;

/// One reading set aside. Fixed state, allocated once: it trades places with the chase's own tables.
pub(super) struct Aside {
    reading: Option<(Fill, PortChase)>,
    /// The port whose reading the last jump took up again.
    taken: Option<u64>,
    last: LastTable,
    table: Box<[Write]>,
}

impl Aside {
    pub(super) fn new() -> Self {
        Self { reading: None, taken: None, last: LastTable::new(), table: vec![Write::NONE; 16 * IDS].into_boxed_slice() }
    }

    pub(super) fn drop_reading(&mut self) {
        self.reading = None;
    }

    /// Whether a reading taken up again goes before anything is read for the port `key`: also before the
    /// marking of its landing block, which would begin another reading in its place.
    pub(super) fn goes_on_before(&self, key: u64) -> bool {
        self.taken.is_some_and(|taken| taken != key)
    }

    /// The port whose reading from `at` is set aside.
    pub(super) fn key(&self, at: Samples) -> Option<u64> {
        self.reading.as_ref().filter(|(_, p)| p.at == at).map(|(f, _)| f.key)
    }
}

impl ExternalChase {
    /// The reading under way, if it is a jump's (of every track that reaches its port) and not finished,
    /// is set aside. Nothing is, once an edit was adopted since the jump. One
    /// already set aside from the same position stays: it is finished first, so none is put off for ever.
    pub(super) fn set_aside(&mut self) {
        if self.edited {
            return;
        }
        let Some(f) = self.fill.filter(|f| f.pass != read::Pass::Done) else { return };
        let Some(p) = self.ports.iter().find(|p| p.key == f.key && p.scope == u16::MAX && !p.turned).copied() else { return };
        if self.aside.key(p.at).is_some() {
            return;
        }
        self.trade();
        self.aside.reading = Some((f, p));
        self.fill = None;
    }

    /// A jump to `at`: a reading set aside from there goes on, any other is dropped.
    pub(super) fn take_up(&mut self, at: Samples) {
        self.edited = false;
        self.aside.taken = None;
        let Some((f, was)) = self.aside.reading.take().filter(|(_, p)| p.at == at) else { return };
        let Some(p) = self.ports.iter_mut().find(|p| p.key == f.key) else { return };
        // A reading past the landing block's writes does not go back for them: when playback writes them in
        // this lap, that cancels the chase's own ([`Self::played`]).
        (p.landing_program, p.marked) = (was.landing_program, was.marked || f.values);
        self.trade();
        self.fill = Some(f);
        self.aside.taken = Some(f.key);
    }

    /// The chase's tables and those set aside trade places: no copy.
    fn trade(&mut self) {
        std::mem::swap(&mut self.last, &mut self.aside.last);
        std::mem::swap(&mut self.table, &mut self.aside.table);
    }
}
