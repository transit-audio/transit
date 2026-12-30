use super::*;

impl StudioApp {
    /// Autosave a modified session within a second of every change, also while recording. The
    /// plugins' own state reaches the session every two minutes (`autosave`).
    pub(crate) fn autosave_changes(&mut self) {
        self.follow_heard_shifts();
        self.follow_external_returns();
        self.follow_press_lead();
        self.poll_journal();
        if let Some(e) = self.autosaver.as_ref().and_then(transit_engine::autosave::Autosaver::failure) {
            self.status.set(format!("Autosave failed: {e}"));
        }
        if self.autosave_dir.is_none() || self.engine.revision == self.autosaved_rev {
            return;
        }
        self.autosaved_rev = self.engine.revision;
        if !self.engine.is_dirty() {
            self.release_autosave(false);
        } else if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    pub(crate) fn queue_autosave(&mut self, root: std::path::PathBuf) {
        self.queue_autosave_ticket(root);
    }

    /// [`StudioApp::queue_autosave`], with the write's ticket (ADR 0073 rule 3.12: a press lead is
    /// written once the plan naming it has landed).
    pub(super) fn queue_autosave_ticket(&mut self, root: std::path::PathBuf) -> transit_engine::autosave::Ticket {
        if let Some(point) = self.recorder.as_ref().and_then(transit_playback::record::Recorder::applied_start)
            && let Some(plan) = self.take_plan.as_mut().filter(|plan| !plan.takes.is_empty())
        {
            plan.start = point.position.sample;
            self.record_start = plan.start;
        }
        self.autosaved_rev = self.engine.revision;
        // Only the newest held journal can still be carried (`hold_journal` moves the older ones
        // on to `Release`).
        let carried = self.held_journals.iter().rposition(|p| matches!(p.step, JournalStep::Queue | JournalStep::Placed(_)));
        let plan = self.take_plan.clone().or_else(|| carried.map(|i| self.held_journals[i].plan.clone()));
        let carries = plan.as_ref().is_some_and(|p| p.midi_placed);
        #[cfg(test)]
        self.checkpoints.push((self.engine.session_arc(), plan.clone()));
        let w = self.autosaver.get_or_insert_with(|| transit_engine::autosave::Autosaver::new(root));
        let ticket = w.write(self.engine.session_arc(), self.engine.path.clone(), plan);
        for (i, p) in self.held_journals.iter_mut().enumerate() {
            p.step = match p.step {
                JournalStep::Queue | JournalStep::Placed(_) if carries && carried == Some(i) => JournalStep::Placed(ticket),
                JournalStep::Queue | JournalStep::Placed(_) | JournalStep::Release => JournalStep::Cleared(ticket),
                JournalStep::Cleared(t) => JournalStep::Cleared(t),
            };
        }
        ticket
    }

    /// Stop placed the pass's MIDI clips in memory. The journal is the only copy of those notes
    /// that a crash leaves, so it is held.
    ///
    /// **Invariant (#808).** A placed pass's journal, its only recoverable copy, is deleted only
    /// once a durable save holds the pass's clips and no durable autosave plan still needs the
    /// journal: either an autosave written and synced after the placement whose plan does not name
    /// the journal (its own handoff: first a write whose plan says the clips are placed, so a crash
    /// then has recovery discard the journal, then one whose plan no longer names it), or the
    /// session file saved by the user (the session is clean). Every held journal follows that
    /// handoff on its own, whatever passes come after it: a newer pass never releases an older
    /// pass's journal. A write that fails or has not landed releases nothing; the journals wait
    /// for the next write that lands. Each is released, at the next poll, as soon as that write
    /// has landed, so the journals held are bounded: the passes placed since the last write
    /// landed, plus at most the newest pass still in its handoff. Deleting one any earlier is what
    /// #808 found: the newest durable autosave still named it unplaced, and recovery found the
    /// pass's MIDI journal missing.
    ///
    /// The failure paths: with no autosave folder there is no plan to pair the journal with and no
    /// recovery that reads it, so it goes at once, as before. Closing with the autosave kept hands
    /// the held journals to the close, which deletes those the kept write does not name once that
    /// write has landed ([`AutosaveClose`]); closing without keeping it (Don't Save, or nothing
    /// unsaved) deletes them with the folder.
    pub(super) fn hold_journal(&mut self, journal: transit_engine::midi_journal::Writer, plan: &transit_engine::io::Recording) {
        if self.autosave_dir.is_none() {
            journal.discard();
            return;
        }
        let plan = transit_engine::io::Recording { midi_journal: Some(journal.path().to_path_buf()), midi_placed: true, ..plan.clone() };
        // The older journals are no longer carried; each goes once a write without it has landed.
        for older in &mut self.held_journals {
            if matches!(older.step, JournalStep::Queue | JournalStep::Placed(_)) {
                older.step = JournalStep::Release;
            }
        }
        self.held_journals.push(PlacedJournal { journal, plan, step: JournalStep::Queue });
    }

    /// A pass kept but not placed (ADR 0039 amendment, A.4) stays recoverable on its own: its
    /// session as the refusal left it and its `plan`, naming its take files and its journal
    /// unplaced, go into a folder of their own under the autosave root
    /// ([`transit_engine::autosave::retain`]), which owns a copy of the journal. The journal is
    /// complete here: Stop appended the pass's last events and flushed them before placing, and
    /// the writer is dropped (the file closed) before the copy is read. Nothing the session does
    /// afterwards (another recording, its journal handoff, a save, a close) touches that folder;
    /// every later launch offers it until it is recovered or discarded. The original journal file
    /// is never deleted here. Returns the folder, or why the pass was not stored (#25): there is no
    /// autosave folder, or the folder could not be written (then no plan is published). Either way
    /// the journal and the take files stay on disk, untouched, and are listed in the session all
    /// the same; nothing says the pass was stored for recovery.
    pub(super) fn retain_refused(
        &mut self,
        journal: Option<transit_engine::midi_journal::Writer>,
        plan: &transit_engine::io::Recording,
    ) -> Result<std::path::PathBuf, NotRetained> {
        // A journal whose header was never written (no latch) is no MIDI recorded (O.5.3).
        let named = journal.as_ref().filter(|j| j.started() || j.failed()).map(|j| j.path().to_path_buf());
        let plan = transit_engine::io::Recording { midi_journal: named, midi_placed: false, ..plan.clone() };
        // The writer only closes the file: a refused pass's journal stays on disk, complete, for
        // `retain` to copy.
        drop(journal);
        let not_retained = |why| NotRetained { why, folders: files_folders(&plan) };
        let Some(root) = self.autosave_dir.clone() else { return Err(not_retained(NotRetainedWhy::NoAutosaveFolder)) };
        #[cfg(test)]
        self.checkpoints.push((self.engine.session_arc(), Some(plan.clone())));
        transit_engine::autosave::retain(&root, self.engine.session(), self.engine.path.as_deref(), &plan)
            .map_err(|e| not_retained(NotRetainedWhy::WriteFailed(e.to_string())))
    }

    /// Move a held journal along (see [`StudioApp::hold_journal`]); every frame.
    pub(crate) fn poll_journal(&mut self) {
        let Some(root) = self.autosave_dir.clone() else { return };
        if self.held_journals.is_empty() {
            return;
        }
        if !self.engine.is_dirty() {
            // Saved (the session file, written and synced, holds the clips) or undone (nothing
            // wants them).
            for p in self.held_journals.drain(..) {
                p.journal.discard();
            }
            return;
        }
        let landed = |t| self.autosaver.as_ref().is_some_and(|w| w.landed(t));
        let mut owed = false;
        let mut kept = Vec::with_capacity(self.held_journals.len());
        for mut p in std::mem::take(&mut self.held_journals) {
            match p.step {
                JournalStep::Cleared(t) if landed(t) => {
                    p.journal.discard();
                    continue;
                }
                JournalStep::Placed(t) if landed(t) => {
                    p.step = JournalStep::Release;
                    owed = true;
                }
                JournalStep::Queue | JournalStep::Release => owed = true,
                JournalStep::Placed(_) | JournalStep::Cleared(_) => {}
            }
            kept.push(p);
        }
        self.held_journals = kept;
        if owed {
            self.queue_autosave(root);
        }
    }

    pub(super) fn autosave_to(&mut self, root: &std::path::Path) -> bool {
        self.queue_autosave(root.to_path_buf());
        let Some(w) = &self.autosaver else { return false };
        let written = w.flush();
        if let Err(e) = &written {
            self.status.set(format!("Autosave failed: {e}"));
        }
        written.is_ok()
    }

    pub(crate) fn write_autosave(&mut self) -> bool {
        self.autosave_dir.clone().is_some_and(|root| self.autosave_to(&root))
    }

    pub(crate) fn release_autosave(&mut self, keep: bool) {
        if let Some(w) = &self.autosaver {
            w.close(keep);
        }
    }

    /// Done with the open session. Unsaved changes stay in its autosave folder for the next
    /// launch, unless the user quit with Quit; a take still recording is finished and always stays.
    /// True when an autosave was written now.
    pub fn close_autosave(&mut self) -> bool {
        let mut close = self.begin_close_autosave();
        let written = close.wait();
        if close.keep
            && let Some(e) = close.failure()
        {
            self.status.set(format!("Autosave failed: {e}"));
        }
        written
    }

    /// [`StudioApp::close_autosave`] handed to the writer and returned at once (issue #789): the
    /// staged quit polls the result while the window keeps painting. The plug-in state capture
    /// for a kept autosave runs here, on this thread, as before.
    pub(crate) fn begin_close_autosave(&mut self) -> AutosaveClose {
        // Captured before the Stop: a take still under way or still to finalize stays protected.
        let protect_take = self.record_engaged() || self.finalizing();
        if self.record_engaged() {
            let _ = self.admit(super::Cause::Stop);
        }
        let keep = self.engine.is_dirty() && (protect_take || !self.quit_requested);
        // Journals still held stay on disk with the autosave that names them, or go with it.
        if keep {
            // The newest is named again, placed, by the kept write (recovery then deletes it).
            if let Some(newest) = self.held_journals.last_mut() {
                newest.step = JournalStep::Queue;
            }
        } else {
            for p in self.held_journals.drain(..) {
                p.journal.discard();
            }
        }
        // The same jobs in the same order as before: the write and its flush, the close, a flush.
        let mut write = None;
        let mut superseded = Vec::new();
        if keep
            && self.capture_for_save(false).is_ok()
            && let Some(root) = self.autosave_dir.clone()
        {
            self.queue_autosave(root);
            write = self.autosaver.as_ref().map(transit_engine::autosave::Autosaver::begin_flush);
            // The journals the kept write does not name: its session holds their clips, so they
            // go once it has landed (`AutosaveClose`). One it names stays for recovery.
            superseded = self
                .held_journals
                .drain(..)
                .filter_map(|p| match p.step {
                    JournalStep::Cleared(_) => Some(p.journal),
                    _ => None,
                })
                .collect();
        }
        let written = if write.is_some() { None } else { Some(false) };
        self.release_autosave(keep);
        let closed = self.autosaver.as_ref().map(transit_engine::autosave::Autosaver::begin_flush);
        // Whatever is still held (no kept write was handed over) stays on disk, untouched.
        self.held_journals.clear();
        AutosaveClose { keep, write, written, failure: None, closed, superseded }
    }

    /// Run part of a frame. If it panics, the session is autosaved (once per change) and the app
    /// carries on instead of quitting.
    pub fn guarded(&mut self, f: impl FnOnce(&mut StudioApp)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).is_ok() || self.panic_rev == self.engine.revision {
            return;
        }
        // Closing (#789): the session's autosave is already closed (or deleted on Don't Save);
        // writing one now would leave a recovery folder the user chose not to keep.
        if self.closing() {
            log::error!("close: internal error while closing (see above); closing goes on");
            return;
        }
        self.panic_rev = self.engine.revision;
        let saved = self.engine.is_dirty() && self.write_autosave();
        self.status.set(if saved {
            "Internal error (see the log). Your changes were autosaved: save them, then restart."
        } else {
            "Internal error (see the log). Restart to be safe."
        });
    }

    /// Replace the open session with unsaved work an earlier run left behind.
    pub fn recover(&mut self, left: &transit_engine::autosave::Leftover) {
        if self.record_engaged() {
            self.status.set("Stop recording before recovering other work.");
            return;
        }
        self.close_autosave();
        // What the engine says while it places the interrupted pass; its lap notes end the line.
        let said = self.lap_mark();
        let recovered = transit_engine::autosave::recover(&mut self.engine, left);
        if recovered.is_ok() {
            // Another session is open now: what was kept of the one before, its armed tracks too, is not this one's.
            self.project_view_replaced();
        }
        // The recovered session's reset is admitted now (ADR 0062 section 7).
        let _ = self.admit(super::Cause::Commands);
        match recovered {
            Ok(transit_engine::autosave::Recovery { missing, midi, refused }) => {
                // An unavailable journal is left alone, including damaged or untrusted journals.
                // A pass kept but not placed keeps the leftover (ADR 0039 amendment, A.4), so
                // every later launch offers recovery again.
                let retry = (midi.is_err() && transit_engine::autosave::midi_journal_usable(left)) || refused.is_some();
                if !retry && self.write_autosave() {
                    transit_engine::autosave::discard(left);
                }
                // The recovery's message, built here and said once (tables E).
                let mut report = match missing.len() {
                    0 => format!("Recovered “{}”. Save it to keep the changes.", left.name),
                    n => recovered_with_missing(&left.name, n),
                };
                match midi {
                    Ok(done) => {
                        if !done.clips.is_empty() {
                            report = format!("{report} {}", recovered_clips(done.clips.len()));
                        }
                        // Notes played before the count-in started are not in the take: said, as a normal Stop says it.
                        if done.before_count_in > 0 {
                            report = format!("{}; {}.", report.trim_end_matches('.'), super::recording::before_count_in_note(done.before_count_in));
                        }
                        // A journal cut off by the crash: how many events came back (O.5.2).
                        if let Some(n) = done.cut_off {
                            report = format!("{report} {}", transit_engine::midi_journal::cut_off_note(n));
                        }
                    }
                    Err(e) => report = format!("{report} The MIDI take couldn't be recovered: {e}"),
                }
                // What the engine said that the musician must hear of (an interrupted punch's
                // MIDI, a recording kept where it was found): each once, in the order said. A
                // sentence a recording notice of this pass says (a take kept unplaced) is said by
                // the notices that lead the report, never a second time here.
                let noticed: Vec<String> = self
                    .engine
                    .notices()
                    .since(said.notices)
                    .filter(|e| transit_engine::recording_notice::is_recording(e))
                    .map(|e| e.reason.clone())
                    .collect();
                let mut forwarded: Vec<String> = Vec::new();
                for m in self.engine.messages_since(said.messages).iter().filter(|m| transit_engine::autosave::reported_at_recovery(m)) {
                    if !forwarded.contains(m) && !noticed.contains(m) {
                        forwarded.push(m.clone());
                    }
                }
                for m in forwarded {
                    report = format!("{report} {m}");
                }
                // What the load of the recovered session corrected in it (#877).
                if let Some(text) = transit_engine::load_notice::text(self.engine.notices().since(said.notices)) {
                    report = format!("{report} {text}");
                }
                if let Some(why) = refused {
                    report = format!("{report} {}.", transit_engine::takes::pass::refused_note(&why));
                }
                self.report_lap_notes(&mut report, said);
                self.status.set(report);
            }
            Err(e) => self.status.set(format!("Couldn't recover “{}”: {e}", left.name)),
        }
    }
}

/// A refused pass that was not stored for crash recovery ([`StudioApp::retain_refused`]): why, and
/// the folders its files are still in. Its text is what the status line says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotRetained {
    pub why: NotRetainedWhy,
    pub folders: Vec<std::path::PathBuf>,
}

/// Why a refused pass was not stored for crash recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotRetainedWhy {
    /// The app has no autosave folder.
    NoAutosaveFolder,
    /// Its recovery folder could not be written: the error.
    WriteFailed(String),
}

impl std::fmt::Display for NotRetained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match &self.why {
            NotRetainedWhy::NoAutosaveFolder => "there is no autosave folder".to_string(),
            NotRetainedWhy::WriteFailed(e) => format!("its recovery folder could not be written: {e}"),
        };
        write!(f, "It could not be stored for crash recovery ({why})")?;
        if !self.folders.is_empty() {
            let folders: Vec<String> = self.folders.iter().map(|d| d.display().to_string()).collect();
            write!(f, "; its files are still on disk in {}", folders.join(", "))?;
        }
        write!(f, ".")
    }
}

/// The folders the take files and the journal of `plan` are in, each once, in plan order.
fn files_folders(plan: &transit_engine::io::Recording) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for dir in plan.takes.iter().map(|t| t.path.as_path()).chain(plan.midi_journal.as_deref()).filter_map(std::path::Path::parent) {
        if !out.iter().any(|d| d == dir) {
            out.push(dir.to_path_buf());
        }
    }
    out
}

/// The status after recovering a session whose `n` audio files could not be loaded or repaired.
fn recovered_with_missing(name: &str, n: usize) -> String {
    let (count, verb) = (super::recording::counted(n, "audio file"), if n == 1 { "is" } else { "are" });
    format!("Recovered “{name}”, but {count} {verb} missing or unreadable. Save it to keep the changes.")
}

/// The session's autosave close, handed to the writer ([`StudioApp::begin_close_autosave`]).
pub(crate) struct AutosaveClose {
    /// Unsaved changes stay in the folder for the next launch.
    pub(crate) keep: bool,
    /// The flush after the kept autosave's write, until it answers.
    write: Option<transit_engine::autosave::FlushWait>,
    /// Whether that write landed, once known.
    written: Option<bool>,
    /// Why it did not land.
    failure: Option<String>,
    /// The flush after the folder's close, until it answers.
    closed: Option<transit_engine::autosave::FlushWait>,
    /// Held journals the kept write does not name: deleted once it landed, left on disk (and
    /// named by the autosave already on disk) when it failed.
    superseded: Vec<transit_engine::midi_journal::Writer>,
}

impl AutosaveClose {
    /// Non-blocking: `Some(written)` once the writer answered both flushes.
    pub(crate) fn poll(&mut self) -> Option<bool> {
        if let Some(answer) = self.write.as_ref().and_then(transit_engine::autosave::FlushWait::poll) {
            self.settle_write(answer);
        }
        if self.closed.as_ref().and_then(transit_engine::autosave::FlushWait::poll).is_some() {
            self.closed = None;
        }
        if self.closed.is_none() { self.written } else { None }
    }

    fn settle_write(&mut self, answer: transit_engine::Result<()>) {
        let superseded = std::mem::take(&mut self.superseded);
        if answer.is_ok() {
            for journal in superseded {
                journal.discard();
            }
        }
        self.written = Some(answer.is_ok());
        self.failure = answer.err().map(|e| e.to_string());
        self.write = None;
    }

    /// Why the kept autosave's write failed, once the writer said so.
    pub(crate) fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Blocks until the writer answered both flushes; true when the kept autosave was written.
    pub(crate) fn wait(&mut self) -> bool {
        if let Some(w) = self.write.take() {
            self.settle_write(w.wait());
        }
        if let Some(c) = self.closed.take() {
            let _ = c.wait();
        }
        self.written.unwrap_or(false)
    }
}

/// What recovery adds when `n` MIDI clips came back from the interrupted recording.
fn recovered_clips(n: usize) -> String {
    format!("{} from the interrupted recording.", super::recording::counted(n, "recovered MIDI clip"))
}

#[cfg(test)]
mod plural_tests {
    use super::*;

    #[test]
    fn recovery_counts_read_right_for_one_and_many() {
        assert_eq!(recovered_with_missing("S", 1), "Recovered “S”, but 1 audio file is missing or unreadable. Save it to keep the changes.");
        assert_eq!(recovered_with_missing("S", 2), "Recovered “S”, but 2 audio files are missing or unreadable. Save it to keep the changes.");
        assert_eq!(recovered_clips(1), "1 recovered MIDI clip from the interrupted recording.");
        assert_eq!(recovered_clips(2), "2 recovered MIDI clips from the interrupted recording.");
    }

    #[test]
    fn a_pass_not_stored_says_why_and_where_its_files_are() {
        let no_folder = NotRetained { why: NotRetainedWhy::NoAutosaveFolder, folders: Vec::new() };
        assert_eq!(no_folder.to_string(), "It could not be stored for crash recovery (there is no autosave folder).");
        let failed = NotRetained { why: NotRetainedWhy::WriteFailed("disk full".into()), folders: vec!["a".into(), "b".into()] };
        assert_eq!(
            failed.to_string(),
            "It could not be stored for crash recovery (its recovery folder could not be written: disk full); its files are still on disk in a, b."
        );
    }
}
