//! Main-thread transaction staging. A reserved action already owns its sequence and
//! return credit, even while its requested snapshot has no compiled plan identity.
use super::*;
use action_lane::{NoteKind, Outcome, Receipt, SendError, Sequence};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice<T: Copy, R: Copy> {
    Session(SessionNotice),
    Action(Receipt<T, R>),
}

#[derive(Clone, Copy)]
struct Waiting {
    sequence: Sequence,
    request: Option<SessionRequestId>,
}

pub struct Control<T: Copy, R: Copy> {
    pub(super) sessions: SessionControl,
    actions: action_lane::Control<T, R>,
    waiting: VecDeque<Waiting>,
    target: Option<(SessionRequestId, RequestState)>,
    prefer_session: bool,
    /// The newest loop revision given out (ADR 0066 section 4): every SetLoop, Play and Record
    /// sent, and every loop a tempo edit's retime moved, takes the next one.
    loop_revision: u64,
}

pub fn endpoints<T: Copy, R: Copy>(target: RenderTarget, limits: PlanLimits) -> (Control<T, R>, plan_bridge::Audio, action_lane::Audio<T, R>) {
    let (sessions, plans) = session_pair(target, limits);
    let (actions, audio) = sessions.actions();
    (
        Control { sessions, actions, waiting: VecDeque::with_capacity(action_lane::CAPACITY), target: None, prefer_session: false, loop_revision: 0 },
        plans,
        audio,
    )
}

impl<T: Copy, R: Copy> Control<T, R> {
    /// A new loop intention (ADR 0066 section 4, "Loop revisions"): it takes the next revision, and
    /// every plan prepared from now on carries it, so a plan the callback adopts after the command
    /// that sent it holds the same intention or a newer one. Returns the revision.
    pub fn note_loop(&mut self, looped: Option<transit_time::Range>) -> u64 {
        self.loop_revision = self.loop_revision.saturating_add(1);
        self.sessions.set_plan_loop(plan_bridge::PlanLoop { looped, revision: self.loop_revision });
        self.loop_revision
    }

    /// The loop the plans carry moved without a command (a tempo edit's retime moved the cycle while
    /// playing): the next plan carries it under a new revision and no SetLoop is sent for it. Same
    /// as the loop carried already: nothing changes. Returns the revision the plans now carry.
    pub fn plan_loop(&mut self, looped: Option<transit_time::Range>) -> u64 {
        match self.sessions.plan_loop() {
            Some(current) if current.looped == looped => current.revision,
            _ => self.note_loop(looped),
        }
    }

    pub fn request(&mut self, session: Arc<Session>, input: Option<Arc<InputRing>>) -> Result<SessionRequestId, PlayerError> {
        let id = self.sessions.request(session, input)?;
        self.target = Some((id, RequestState::Preparing));
        // Resolve coalescing before the caller can collect the session's terminal notice.
        self.resolve();
        Ok(id)
    }

    pub fn replace_session(&mut self, session: Arc<Session>, input: Option<Arc<InputRing>>) -> Result<SessionRequestId, PlayerError> {
        let id = self.sessions.replace_session(session, input)?;
        self.target = Some((id, RequestState::Preparing));
        self.resolve();
        Ok(id)
    }

    pub fn service(&mut self, make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>) {
        let in_flight = self.sessions.published;
        self.sessions.service(make);
        if let Some(published) = in_flight
            && matches!(self.sessions.state(published.id), RequestState::Finished(SessionOutcome::Rejected(_)))
        {
            self.actions.reject_plan(published.generation);
        }
        if let Some((id, state)) = &mut self.target {
            let observed = self.sessions.state(*id);
            if observed != RequestState::Unknown {
                *state = observed;
            }
        }
        self.resolve();
    }

    /// The prerequisite is the snapshot requested at admission, not whichever plan
    /// happens to be current when the callback eventually handles the action.
    pub fn send_action(&mut self, payload: T, needs_session: bool) -> Result<Sequence, PlayerError> {
        if self.sessions.faulted() {
            return Err(PlayerError::Faulted);
        }
        let request = if needs_session { Some(self.target.ok_or(PlayerError::NoSession)?.0) } else { None };
        let sequence = self.actions.reserve_action(payload).map_err(PlayerError::Action)?;
        self.waiting.push_back(Waiting { sequence, request });
        self.resolve();
        Ok(sequence)
    }

    pub fn send_note(&mut self, payload: T, kind: NoteKind) -> Result<Sequence, PlayerError> {
        if self.sessions.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.actions.send_note(payload, kind).map_err(PlayerError::Action)
    }

    pub fn stop(&mut self) -> Result<Sequence, PlayerError> {
        if self.sessions.faulted() {
            return Err(PlayerError::Faulted);
        }
        // Clock follow (rig builds): every Stop sent to the callback is logged with its call path, so
        // a stop of followed playback that did not come from the master names its source.
        #[cfg(feature = "clock-follow-rig")]
        log::info!("clock follow (rig): Stop sent to the callback; from:\n{}", std::backtrace::Backtrace::force_capture());
        let sequence = self.actions.stop().map_err(PlayerError::Action)?;
        self.waiting.clear(); // stop() produced a receipt for every reserved action.
        Ok(sequence)
    }

    pub fn all_notes_off(&mut self) -> Result<Sequence, PlayerError> {
        if self.sessions.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.actions.all_notes_off().map_err(PlayerError::Action)
    }

    /// Monotonic acknowledgments: all recovery requests up to each returned sequence
    /// have reached the handler. Admission itself is never an execution acknowledgment.
    pub fn recovery_progress(&self) -> (Sequence, Sequence) {
        self.actions.recovery_progress()
    }

    fn resolve(&mut self) {
        // At most CAPACITY iterations; no producer can extend this main-thread pass.
        while let Some(waiting) = self.waiting.front().copied() {
            let state = waiting.request.map(|id| {
                let observed = self.sessions.state(id);
                if observed == RequestState::Unknown {
                    self.target.filter(|(target, _)| *target == id).map_or(observed, |(_, state)| state)
                } else {
                    observed
                }
            });
            let resolved = match state {
                Some(RequestState::Preparing) if !self.sessions.faulted() => break,
                Some(RequestState::Published(generation) | RequestState::Finished(SessionOutcome::Applied { generation })) => {
                    self.publish(waiting.sequence, Some(generation))
                }
                None if !self.sessions.faulted() => self.publish(waiting.sequence, None),
                Some(RequestState::Finished(SessionOutcome::Superseded)) => self.actions.cancel_reserved(waiting.sequence, Outcome::PlanSuperseded),
                Some(RequestState::Finished(SessionOutcome::Rejected(_))) => self.actions.cancel_reserved(waiting.sequence, Outcome::PlanRejected),
                _ => self.actions.cancel_reserved(waiting.sequence, Outcome::Faulted),
            };
            if !resolved {
                break;
            }
            self.waiting.pop_front();
        }
    }

    fn publish(&mut self, sequence: Sequence, plan: Option<PlanGeneration>) -> bool {
        match self.actions.publish_reserved(sequence, plan) {
            Ok(()) => true,
            // Preserve ownership and order under defensive saturation.
            Err(SendError::Full { .. } | SendError::EarlierReservation) => false,
            Err(_) => {
                self.sessions.fault();
                false
            }
        }
    }

    /// Bounded copying into reusable caller storage. Session and action results take
    /// turns, so either class remains observable under continuous traffic in the other.
    pub fn poll_notices(&mut self, out: &mut [Option<Notice<T, R>>]) -> usize {
        self.resolve();
        out.fill(None);
        let mut count = 0;
        for slot in out {
            self.prefer_session = !self.prefer_session;
            let notice = if self.prefer_session {
                self.session_notice().or_else(|| self.actions.reclaim().map(Notice::Action))
            } else {
                self.actions.reclaim().map(Notice::Action).or_else(|| self.session_notice())
            };
            if notice.is_none() {
                break;
            }
            *slot = notice;
            count += 1;
        }
        count
    }

    fn session_notice(&mut self) -> Option<Notice<T, R>> {
        let mut slot = [None];
        self.sessions.poll_notices(&mut slot);
        slot[0].map(Notice::Session)
    }

    /// Call only after callbacks are quiescent, on the instances' creating thread.
    pub fn retire(self, plans: plan_bridge::Audio, audio: action_lane::Audio<T, R>) -> (Vec<Notice<T, R>>, Vec<SlotBinding>) {
        let mut notices: Vec<_> = self.actions.retire(audio).into_iter().map(Notice::Action).collect();
        let (sessions, released) = self.sessions.retire(plans);
        notices.extend(sessions.into_iter().map(Notice::Session));
        (notices, released)
    }
}
