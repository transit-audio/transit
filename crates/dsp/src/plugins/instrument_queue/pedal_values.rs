//! ADR 0059, Decision 1, "Pedals": queued pedal value changes validated at delivery.
//!
//! A pedal value change (a value of CC 64, 66, 67 or 69 of the pedal's latest class) owns nothing,
//! but it belongs to the press it was admitted under: a value of the down class to the press then
//! open, a value of the up class to the latest press of its channel and pedal while that press is
//! still outstanding (none: the value is untied). At delivery, in effective delivery order:
//!
//! - a down-class value is handed only inside its own reservation's delivery interval (its start
//!   handed or earlier in the batch, its release neither handed nor earlier in the batch), and only
//!   while the panic or Stop has not revoked that reservation's values;
//! - an up-class value is handed only while no other reservation of its channel and pedal is
//!   active at its position (an untied one: while none is).
//!
//! Anything else is discarded and counted, its ordinary slots returned. A queued later release
//! does not invalidate an earlier value: ordinary playing (press, values, release) hands every
//! value.
//!
//! **Identity.** A queued value names its reservation by a token, not by a ledger slot, so a freed
//! and reused slot can never be mistaken for the value's own reservation. A token is taken (from a
//! fixed pool) by the first tied value attempted under a reservation (before the allowance check,
//! so a refused value can take it; it then stays with the reservation) and maps to that
//! reservation's slot until the reservation ends; then it is retired (it maps to nothing) and is
//! returned to the pool only when no queued value holds it any longer. Every live token is either
//! mapped to an outstanding reservation (at most [`ENTRIES`]) or retired and held by at least one
//! queued value, which holds an ordinary slot (at most [`ORDINARY`]), so the pool of
//! [`TOKENS`] = 704 + 1,024 = 1,728 never runs out and no token is reused while referenced.
//!
//! **Projection.** Ledger stages change only when a processing call returns
//! ([`super::delivery::Delivery::finish`]); a batch is checked against a projection: the committed
//! state plus the starts and releases earlier in the same batch, kept apart and dropped when the
//! batch ends, so a call that fails or is never made commits nothing projected.
//!
//! **Cost.** Constant work per candidate value (a direct token lookup, the entry's stages and two
//! bits of projection, a per-channel-and-pedal active count), with no search and no pass over the
//! queue; the counts are kept incrementally as starts and releases are handed.
//!
//! Fixed-size and allocation-free after [`Values::new`]: real-time safe.

use super::delivery::ORDINARY;
use super::ledger::{ENTRIES, Entry, Ledger, Owner, Release, Start};
use crate::event::{Message, PluginEvent};

/// Reservation tokens: one per outstanding reservation plus one per queued value whose reservation
/// has ended.
pub const TOKENS: usize = ENTRIES + ORDINARY;
/// No token, or a token mapped to no reservation (retired).
const NONE: u16 = u16::MAX;
/// The token's values were revoked (the panic or Stop): a flag in its reference count.
const REVOKED: u16 = 0x8000;
/// Channels by pedal kinds.
const KINDS: usize = 16 * 4;
/// A set of ledger entries as bits.
const WORDS: usize = ENTRIES.div_ceil(64);

/// The index of a pedal (CC 64, 66, 67, 69) on its channel among the 64 channel-and-pedal pairs.
#[must_use]
pub const fn pedal_index(channel: u8, cc: u8) -> Option<usize> {
    let k = match cc {
        64 => 0,
        66 => 1,
        67 => 2,
        69 => 3,
        _ => return None,
    };
    Some((channel as usize & 0x0F) * 4 + k)
}

/// Whether `ev` is a pedal value of the down class.
const fn down(value: u8) -> bool {
    value >= 64
}

/// One token: the ledger slot it names (or [`NONE`]: retired) and how many queued values hold it,
/// with the [`REVOKED`] flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Token {
    entry: u16,
    refs: u16,
}

/// The pedal-value state of one hosted queue.
#[derive(Debug, Clone)]
pub(super) struct Values {
    tokens: Box<[Token]>,
    /// Tokens not in use (a stack).
    free: Vec<u16>,
    /// The token of each ledger slot's reservation, or [`NONE`].
    of_entry: Box<[u16]>,
    /// The latest press admitted per channel and pedal (a ledger slot, checked on use), or [`NONE`].
    latest: [u16; KINDS],
    /// Committed: pedal reservations per channel and pedal whose start was handed and whose release
    /// was not.
    active: [u16; KINDS],
    /// Values discarded at delivery so far.
    pub discarded: u64,
}

/// How a pedal value is admitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tie {
    /// Under the reservation of token `.0`.
    Token(u16),
    /// Under no reservation (an up-class value with no outstanding press).
    Untied,
}

/// The projection of one batch: the starts and releases handed earlier in it, and the active
/// counts at the current position.
pub(super) struct Projection {
    started: [u64; WORDS],
    released: [u64; WORDS],
    active: [u16; KINDS],
}

fn bit(bits: &[u64; WORDS], i: u16) -> bool {
    bits.get(usize::from(i) / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
}

fn set(bits: &mut [u64; WORDS], i: u16) {
    if let Some(w) = bits.get_mut(usize::from(i) / 64) {
        *w |= 1 << (i % 64);
    }
}

/// The channel-and-pedal index of a pedal entry.
fn entry_pedal(e: &Entry) -> Option<usize> {
    match e.owner {
        Owner::Pedal { cc } => pedal_index(e.channel, cc),
        Owner::Note { .. } => None,
    }
}

impl Projection {
    /// Whether entry `i` is active at the current position: its start handed or earlier in the
    /// batch, its release neither.
    fn active_now(&self, ledger: &Ledger, i: u16) -> bool {
        ledger.get(i).is_some_and(|e| (e.start == Start::Handed || bit(&self.started, i)) && e.release != Release::Handed && !bit(&self.released, i))
    }

    /// Entry `i`'s start is at the current position.
    pub fn start(&mut self, ledger: &Ledger, i: u16) {
        let Some(p) = ledger.get(i).and_then(entry_pedal) else { return };
        if !self.active_now(ledger, i)
            && let Some(n) = self.active.get_mut(p)
        {
            *n = n.saturating_add(1);
        }
        set(&mut self.started, i);
    }

    /// Entry `i`'s release is at the current position.
    pub fn release(&mut self, ledger: &Ledger, i: u16) {
        let Some(p) = ledger.get(i).and_then(entry_pedal) else { return };
        if self.active_now(ledger, i)
            && let Some(n) = self.active.get_mut(p)
        {
            *n = n.saturating_sub(1);
        }
        set(&mut self.released, i);
    }
}

impl Values {
    /// The empty state, its storage allocated here (control thread).
    #[must_use]
    pub fn new() -> Self {
        let mut free = Vec::with_capacity(TOKENS);
        free.extend((0..TOKENS as u16).rev());
        Self {
            tokens: vec![Token { entry: NONE, refs: 0 }; TOKENS].into_boxed_slice(),
            free,
            of_entry: vec![NONE; ENTRIES].into_boxed_slice(),
            latest: [NONE; KINDS],
            active: [0; KINDS],
            discarded: 0,
        }
    }

    /// Bytes of element storage allocated here (storage accounting).
    #[must_use]
    pub fn storage(&self) -> usize {
        self.tokens.len() * size_of::<Token>() + self.free.capacity() * size_of::<u16>() + self.of_entry.len() * size_of::<u16>()
    }

    /// A press of `cc` on `channel` was admitted into entry `i`.
    pub fn pressed(&mut self, i: u16, channel: u8, cc: u8) {
        if let Some(l) = pedal_index(channel, cc).and_then(|p| self.latest.get_mut(p)) {
            *l = i;
        }
    }

    /// How a value of `cc` on `channel` admitted now is tied: down-class values to the open press,
    /// up-class values to the latest press while it is outstanding. `None` only if no token is free,
    /// which the pool's size rules out (the caller refuses the value then).
    pub fn tie(&mut self, ledger: &Ledger, channel: u8, cc: u8, value: u8) -> Option<Tie> {
        let ch = channel & 0x0F;
        let Some(p) = pedal_index(ch, cc) else { return Some(Tie::Untied) };
        let slot = self.latest.get(p).copied().unwrap_or(NONE);
        let ours = ledger.get(slot).is_some_and(|e| e.channel == ch && e.owner == Owner::Pedal { cc } && (!down(value) || e.open()));
        if !ours {
            return Some(Tie::Untied);
        }
        self.token_of(slot).map(Tie::Token)
    }

    /// The token of the reservation in slot `i`, taken from the pool the first time.
    fn token_of(&mut self, i: u16) -> Option<u16> {
        let t = self.of_entry.get(usize::from(i)).copied()?;
        if t != NONE {
            return Some(t);
        }
        let t = self.free.pop()?;
        if let Some(tok) = self.tokens.get_mut(usize::from(t)) {
            *tok = Token { entry: i, refs: 0 };
        }
        if let Some(m) = self.of_entry.get_mut(usize::from(i)) {
            *m = t;
        }
        Some(t)
    }

    /// A queued value now holds token `t`.
    pub fn hold(&mut self, t: u16) {
        if let Some(tok) = self.tokens.get_mut(usize::from(t)) {
            tok.refs = tok.refs.wrapping_add(1);
        }
    }

    /// A queued value holding token `t` was consumed (handed or discarded).
    pub fn release_token(&mut self, t: u16) {
        let Some(tok) = self.tokens.get_mut(usize::from(t)) else { return };
        tok.refs = (tok.refs & REVOKED) | (tok.refs & !REVOKED).saturating_sub(1);
        if tok.refs & !REVOKED == 0 && tok.entry == NONE {
            *tok = Token { entry: NONE, refs: 0 };
            if self.free.len() < self.free.capacity() {
                self.free.push(t);
            }
        }
    }

    /// The reservation in slot `i` ended (its entry is freed): its token, if any, is retired, and
    /// returned to the pool once no queued value holds it.
    pub fn retire(&mut self, i: u16) {
        let Some(m) = self.of_entry.get_mut(usize::from(i)) else { return };
        let t = std::mem::replace(m, NONE);
        let Some(tok) = self.tokens.get_mut(usize::from(t)) else { return };
        tok.entry = NONE;
        if tok.refs & !REVOKED == 0 {
            *tok = Token { entry: NONE, refs: 0 };
            if self.free.len() < self.free.capacity() {
                self.free.push(t);
            }
        }
    }

    /// The panic or Stop: the down-class values queued under every outstanding reservation lose
    /// their eligibility (the owed releases stay owed); up-class values keep the up-class rule (handed
    /// when no other reservation of their pedal is active). One pass over the slots.
    pub fn revoke_all(&mut self) {
        for &t in self.of_entry.iter() {
            if let Some(tok) = self.tokens.get_mut(usize::from(t)) {
                tok.refs |= REVOKED;
            }
        }
    }

    /// Entry `e`'s start was handed in a call (committed).
    pub fn started(&mut self, e: &Entry) {
        if let Some(n) = entry_pedal(e).and_then(|p| self.active.get_mut(p)) {
            *n = n.saturating_add(1);
        }
    }

    /// Entry `e`'s release was handed in a call (committed); its start was handed before.
    pub fn released(&mut self, e: &Entry) {
        if let Some(n) = entry_pedal(e).and_then(|p| self.active.get_mut(p)) {
            *n = n.saturating_sub(1);
        }
    }

    /// The committed counts again from the ledger (after a processing error re-owes releases it
    /// handed). One pass over the slots; never on an ordinary call.
    pub fn recount(&mut self, ledger: &Ledger) {
        self.active = [0; KINDS];
        for (_, e) in ledger.iter() {
            if e.start == Start::Handed
                && e.release != Release::Handed
                && let Some(n) = entry_pedal(e).and_then(|p| self.active.get_mut(p))
            {
                *n = n.saturating_add(1);
            }
        }
    }

    /// A batch's projection, starting from the committed state.
    #[must_use]
    pub fn project(&self) -> Projection {
        Projection { started: [0; WORDS], released: [0; WORDS], active: self.active }
    }

    /// Whether the pedal value `ev` (tied by `tie`) may be handed at the projection's position.
    #[must_use]
    pub fn eligible(&self, proj: &Projection, ledger: &Ledger, ev: &PluginEvent, tie: Tie) -> bool {
        let Message::Control { cc, value } = ev.message else { return true };
        let Some(p) = pedal_index(ev.channel, cc) else { return true };
        let active = proj.active.get(p).copied().unwrap_or(0);
        let tok = match tie {
            Tie::Token(t) => self.tokens.get(usize::from(t)).copied().unwrap_or(Token { entry: NONE, refs: 0 }),
            Tie::Untied => Token { entry: NONE, refs: 0 },
        };
        let own = tok.entry != NONE && proj.active_now(ledger, tok.entry);
        if down(value) { own && tok.refs & REVOKED == 0 } else { active == u16::from(own) }
    }

    /// Test seam: the identity and count invariants, given how many queued values hold each token
    /// (`held`): every token is free or in use, never both; a token in use names an outstanding
    /// reservation whose slot maps back to it, or is retired and held by a queued value; its
    /// reference count is the number of queued values holding it; the committed active counts equal
    /// a recount from the ledger.
    #[cfg(test)]
    pub fn check(&self, ledger: &Ledger, held: &[u16]) -> Result<(), String> {
        let mut free = vec![false; TOKENS];
        for &t in &self.free {
            let f = free.get_mut(usize::from(t)).ok_or("free token out of range")?;
            if *f {
                return Err(format!("token {t} free twice"));
            }
            *f = true;
        }
        for (t, tok) in self.tokens.iter().enumerate() {
            let refs = tok.refs & !REVOKED;
            let want = held.get(t).copied().unwrap_or(0);
            if refs != want {
                return Err(format!("token {t}: {refs} references, {want} queued values hold it"));
            }
            if free.get(t).copied().unwrap_or(false) {
                if tok.entry != NONE || refs != 0 {
                    return Err(format!("free token {t} in use"));
                }
                continue;
            }
            if tok.entry == NONE {
                if refs == 0 {
                    return Err(format!("token {t} retired, unheld and not free"));
                }
            } else if ledger.get(tok.entry).is_none() || self.of_entry.get(usize::from(tok.entry)).copied() != Some(t as u16) {
                return Err(format!("token {t} names slot {} that does not map back", tok.entry));
            }
        }
        for (i, &t) in self.of_entry.iter().enumerate() {
            if t != NONE && self.tokens.get(usize::from(t)).map(|x| x.entry) != Some(i as u16) {
                return Err(format!("slot {i} maps to token {t} that names another slot"));
            }
        }
        let mut again = self.clone();
        again.recount(ledger);
        if again.active != self.active {
            return Err(format!("active counts {:?} differ from a recount {:?}", self.active, again.active));
        }
        Ok(())
    }

    /// Test seam: tokens in use.
    #[cfg(test)]
    pub fn tokens_in_use(&self) -> usize {
        TOKENS - self.free.len()
    }
}

impl Default for Values {
    fn default() -> Self {
        Self::new()
    }
}
