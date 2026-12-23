//! The plug-in host thread stopped responding inside a plug-in (issue #205; ADR 0018 amendment
//! 2026-12-09, sections D.3 and F.6): the main window names the plug-in and the call and says what
//! that means with one plug-in main thread: every plug-in waits for it, their windows stop
//! responding and no plug-in loads meanwhile, while audio keeps playing. It offers Save now,
//! "Hide <plug-in>'s windows" (`transit_plugin_host::Host::hide_stuck_windows`: the stuck thread's
//! windows are asked to hide, no job is sent and nothing is quarantined, so when the call returns
//! every plug-in answers again) and Later, so ending the ghosted editor window with End Task, which
//! ends transit, is never the only way out.

use crate::StudioApp;
use crate::arrange::{R4, r4};
use std::sync::Arc;
use std::time::Duration;
use transit_playback::{RELOG_EVERY, StuckCall};

/// The window as last drawn, for `ui.inspect` and tests.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct HostHangLayout {
    /// The window's text (empty: not shown).
    pub lines: Vec<String>,
    /// The "Hide <plug-in>'s windows" button's label.
    pub hide_label: String,
    pub save: Option<R4>,
    pub hide: Option<R4>,
    pub later: Option<R4>,
}

/// A stuck call the user closed the message for (Later or Hide), and how long it had run then.
struct Dismissed {
    thread: String,
    plugin: Arc<str>,
    call: &'static str,
    at: Duration,
    /// Later: the message comes back at the watchdog's next relog. Hide: not for this call.
    until_relog: bool,
}

impl Dismissed {
    fn new(s: &StuckCall, until_relog: bool) -> Dismissed {
        Dismissed { thread: s.thread.clone(), plugin: Arc::clone(&s.plugin), call: s.call, at: s.stuck_for, until_relog }
    }

    /// Whether this still hides `s` (#205 review): only the same call on the same thread; a Later
    /// only until the watchdog's next relog ([`RELOG_EVERY`]). A different stuck call (one that
    /// started after this one returned runs for less time than `at`) shows the message again.
    fn hides(&self, s: &StuckCall) -> bool {
        self.thread == s.thread
            && self.plugin == s.plugin
            && self.call == s.call
            && s.stuck_for >= self.at
            && (!self.until_relog || s.stuck_for < self.at + RELOG_EVERY)
    }
}

/// What the window remembers.
#[derive(Default)]
pub struct HostHang {
    /// The stuck calls the user chose Later (until the next relog) or Hide for.
    dismissed: Vec<Dismissed>,
    pub layout: HostHangLayout,
}

/// The End Task warning: a Windows sentence (macOS hosts inline and has no message).
#[cfg(windows)]
const END_TASK: &str = "Do not end a plug-in window with End Task: that ends transit. Save now first.";
#[cfg(not(windows))]
const END_TASK: &str = "Save now first: transit cannot stop the plug-in's call.";
/// When the hide takes effect: Windows applies it when the stuck thread next reads its messages;
/// on Linux another X connection hides the windows at once (#147).
#[cfg(windows)]
const HIDE_WHEN: &str = " once Windows allows";
#[cfg(not(windows))]
const HIDE_WHEN: &str = "";

/// The hide button's label (ADR 0018 F.6): "Hide <plug-in>'s windows".
#[must_use]
pub fn hide_label(s: &StuckCall) -> String {
    format!("Hide {}'s windows", s.plugin)
}

/// The message for the stuck call `s`: what happened, what it means for the other plug-ins, and
/// what each button does.
#[must_use]
pub fn lines(s: &StuckCall) -> Vec<String> {
    let waiting = match s.others() {
        0 => "Every plug-in waits until it returns: no plug-in loads meanwhile.".to_string(),
        1 => "Every plug-in waits until it returns: the other plug-in stops responding, its windows too, and no plug-in loads meanwhile.".to_string(),
        n => format!(
            "Every plug-in waits until it returns: the {n} other plug-ins stop responding, their windows too, and no plug-in loads meanwhile."
        ),
    };
    vec![
        format!("{} has not returned from {} for {} s.", s.plugin, s.call, s.stuck_for.as_secs()),
        waiting,
        "Audio keeps playing. Saving keeps the state each plug-in had when it was last read, so changes made since then are not saved.".into(),
        END_TASK.into(),
        format!(
            "{} asks the plug-in windows to hide{HIDE_WHEN}; transit sends {} nothing and keeps waiting. If the call returns, every plug-in answers again and the hidden windows close: open an editor again from its slot. If it never returns, save and restart transit. If the plug-in shows a dialog of its own, choose Later first: it may recover when you answer it.",
            hide_label(s),
            s.plugin
        ),
    ]
}

/// The message's title (its window's id).
pub(crate) const TITLE: &str = "A plug-in is not responding";

#[derive(Clone, Copy)]
enum Act {
    Save,
    Hide,
    Later,
}

/// Whether the message shows now: a host thread is stuck in a call the user has not closed the
/// message for (#770: the message is a modal, so the app's modal fact asks).
pub(crate) fn shown(app: &StudioApp) -> bool {
    let Some(p) = &app.player else { return false };
    p.plugin_host_stuck().iter().any(|s| !app.host_hang.dismissed.iter().any(|d| d.hides(s)))
}

/// Draws the message while a host thread is stuck and the user has neither hidden its windows for
/// this call nor chosen Later for it in the last minute. It is a modal that sits above any other
/// dialog (#770): its Save now, Hide and Later are always within reach.
pub fn window(app: &mut StudioApp, ctx: &egui::Context) {
    app.host_hang.layout = HostHangLayout::default();
    let Some(p) = &app.player else { return };
    let all: Vec<StuckCall> = p.plugin_host_stuck();
    // A dismissal lasts while its call is stuck (a Later until the relog); one whose call ended is
    // forgotten.
    app.host_hang.dismissed.retain(|d| all.iter().any(|s| d.hides(s)));
    let Some(first) = all.iter().find(|s| !app.host_hang.dismissed.iter().any(|d| d.hides(s))) else { return };
    let lines = lines(first);
    let hide_label = hide_label(first);
    let mut layout = HostHangLayout { lines: lines.clone(), hide_label: hide_label.clone(), ..HostHangLayout::default() };
    let mut act = None;
    crate::theme::modal_window(ctx, TITLE).on_top().collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(
        ctx,
        |ui| {
            ui.set_max_width(460.0);
            for l in &lines {
                ui.label(l);
            }
            ui.add_space(crate::theme::SPACE);
            ui.horizontal(|ui| {
                let save = ui.button("Save now");
                let hide = ui.button(&hide_label);
                let later = ui.button("Later");
                layout.save = Some(r4(save.rect));
                layout.hide = Some(r4(hide.rect));
                layout.later = Some(r4(later.rect));
                for (r, a) in [(save, Act::Save), (hide, Act::Hide), (later, Act::Later)] {
                    if r.clicked() {
                        act = Some(a);
                    }
                }
            });
        },
    );
    app.host_hang.layout = layout;
    let first = first.clone();
    let plugin = Arc::clone(&first.plugin);
    match act {
        Some(Act::Save) => {
            let (mark, rev) = (app.engine.message_pushes(), app.status.message_rev());
            if app.save() {
                let saved = format!("Saved; {plugin} and the plug-ins waiting for it keep the state they had when they were last read");
                let status = match app.save_notes_line(mark) {
                    Some(notes) => format!("{saved}. {notes}"),
                    None => saved,
                };
                // The save may have said that the audio output is dead: that is another reason.
                let dead = app.status.message_rev() != rev && app.status.last_text().contains(crate::host::SAVED_WITH_STORED_STATES);
                let status = if dead { format!("{}. {}", status.trim_end_matches('.'), crate::host::SAVED_WITH_STORED_STATES) } else { status };
                let said_text = app.with_state_notice(status);
                app.status.set(said_text);
            }
        }
        Some(Act::Hide) => {
            app.hide_stuck_plugin_windows();
            app.host_hang.dismissed.push(Dismissed::new(&first, false));
        }
        Some(Act::Later) => app.host_hang.dismissed.push(Dismissed::new(&first, true)),
        None => {}
    }
}

impl HostHang {
    /// Forgets every Later and Hide (tests: the message comes back at once, as at the relog).
    #[cfg(test)]
    pub(crate) fn forget_later(&mut self) {
        self.dismissed.clear();
    }
}

impl StudioApp {
    /// "Hide <plug-in>'s windows" (ADR 0018 F.6): asks the stuck host thread's windows to hide and
    /// sends it nothing; the status line names the plug-in and says the plug-ins come back when it
    /// returns.
    pub fn hide_stuck_plugin_windows(&mut self) {
        let Some(p) = &self.player else { return };
        let hidden = p.hide_stuck_plugin_windows();
        let names: Vec<&str> = hidden.plugins.iter().map(|n| &**n).collect();
        self.status.set(if names.is_empty() {
            "No plug-in is stuck now".into()
        } else {
            let names = names.join(", ");
            format!("Asked the plug-in windows to hide; transit keeps waiting for {names}, and every plug-in answers again when it returns")
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stuck(call: &'static str, secs: u64, hosted: usize) -> StuckCall {
        StuckCall { thread: "plugin-host-0".into(), plugin: Arc::from("Tape Hiss Pro"), call, stuck_for: Duration::from_secs(secs), hosted }
    }

    #[test]
    fn a_later_lasts_until_the_next_relog_and_only_for_its_call() {
        let s = stuck(transit_plugin_host::call::WINDOW_MESSAGE, 130, 6);
        let later = Dismissed::new(&s, true);
        assert!(later.hides(&s));
        assert!(later.hides(&stuck(s.call, 189, 6)), "within the minute");
        assert!(!later.hides(&stuck(s.call, 190, 6)), "back at the relog");
        assert!(!later.hides(&stuck(transit_plugin_host::call::EDITOR_OPEN, 130, 6)), "another call shows");
        assert!(!later.hides(&stuck(s.call, 5, 6)), "the thread stuck again in a new call shows");
        assert!(!later.hides(&StuckCall { thread: "plugin-host-1".into(), ..s.clone() }), "another thread shows");
    }

    /// F.6: Hide closes the message for the call it was chosen for, for as long as that call runs;
    /// a new stuck call shows it again.
    /// Negative control: `Dismissed::new(.., true)` for Hide: the message is back at the relog.
    #[test]
    fn a_hide_lasts_while_its_call_runs_and_only_for_that_call() {
        let s = stuck(transit_plugin_host::call::CREATING, 130, 2);
        let hidden = Dismissed::new(&s, false);
        assert!(hidden.hides(&stuck(s.call, 600, 2)), "past the relog too");
        assert!(!hidden.hides(&stuck(s.call, 5, 2)), "a new stuck call shows");
        assert!(!hidden.hides(&stuck(transit_plugin_host::call::STATE_READ, 600, 2)), "another call shows");
    }

    /// The message names the plug-in and the call, says every plug-in waits (counting the others
    /// on the thread), and names the hide button by the plug-in.
    #[test]
    fn the_message_says_every_plug_in_waits_and_names_the_hide() {
        let call = transit_plugin_host::call::CREATING;
        let alone = lines(&stuck(call, 130, 0));
        assert_eq!(alone[0], format!("Tape Hiss Pro has not returned from {call} for 130 s."));
        assert_eq!(alone[1], "Every plug-in waits until it returns: no plug-in loads meanwhile.");
        let many = lines(&stuck(call, 130, 3));
        assert!(many[1].starts_with("Every plug-in waits until it returns: the 3 other plug-ins stop responding"), "{}", many[1]);
        let one = lines(&stuck(transit_plugin_host::call::WINDOW_MESSAGE, 130, 2));
        assert!(one[1].contains("the other plug-in stops responding, its windows too"), "the stuck plug-in is one of the two hosted: {}", one[1]);
        assert!(many[4].starts_with("Hide Tape Hiss Pro's windows asks the plug-in windows to hide"), "{}", many[4]);
        assert!(many[4].contains("transit sends Tape Hiss Pro nothing and keeps waiting"), "{}", many[4]);
        assert!(many[4].contains("the hidden windows close: open an editor again from its slot"), "{}", many[4]);
        assert_eq!(hide_label(&stuck(call, 130, 3)), "Hide Tape Hiss Pro's windows");
    }
}
