//! #846: every question that offers to save says when the save would keep plug-in settings stored before,
//! by what is true as it shows: the one that quits while something renders, and one that waited for an
//! automation pass to end.
use super::dead_output_words::host_gains;
use super::*;

const SENTENCE: &str = " The audio device has stopped. Recent changes to plug-in settings may not be saved.";

/// Exports made on this thread make their hosted plug-ins as gains, on a host of their own: never from
/// the machine's plug-ins, which the first real one would look for.
struct ExportsHostGains;

impl ExportsHostGains {
    fn new() -> Self {
        use transit_plugin_host::{Config, Host};
        transit_engine::io::offline_render::hooks::install(
            Host::new(Config { inline: true, ..Config::default() }),
            std::sync::Arc::new(|spec: &transit_mix::InstanceSpec, rate, block| transit_mix::create_instance("gain", None, rate, block, spec.ch)),
        );
        Self
    }
}

impl Drop for ExportsHostGains {
    fn drop(&mut self) {
        transit_engine::io::offline_render::hooks::clear();
    }
}

/// A host that plays a session with a hosted plug-in on the take's track (or without one).
fn playing(hosted: bool, tag: &str) -> Rig {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("save-questions-{tag}"));
    r.t.app.test_watch.get_or_insert_with(Default::default);
    if hosted {
        host_gains(&r);
        let insert = transit_model::Insert::new("clap:test.dead846");
        r.t.app.engine.session_mut().track_mut(r.take).unwrap().mixer.inserts[0] = Some(insert);
    }
    r.cmd("track.new", json!({"kind": "audio", "name": "Before"}));
    pump(&mut r, 40);
    let path = r.dir.join("Asked.transit");
    r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
    pump(&mut r, 2);
    r.cmd("transport.play", json!({}));
    pump(&mut r, 20);
    r
}

fn lose_the_output(r: &mut Rig) {
    assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
    r.t.frames(1);
    assert!(r.t.app.output_stopped());
}

/// The quit question's detail as drawn, without what it says of the render.
fn quit_detail(r: &Rig) -> String {
    let detail = crate::chrome::modal_layout(&r.t.ctx, crate::closing::quit_question_id()).unwrap().detail_text.unwrap();
    let at = detail.find("Your changes are lost").unwrap_or_else(|| panic!("it does not offer to save: {detail:?}"));
    detail[at..].to_string()
}

/// Quit while an export runs: the question says it exactly when the save it offers says it afterwards.
#[test]
fn quitting_during_an_export_says_when_plugin_settings_may_not_be_saved() {
    let _hosted = ExportsHostGains::new();
    for (hosted, dies, edited, warns) in
        [(true, true, true, true), (true, true, false, false), (true, false, true, false), (false, true, true, false)]
    {
        let what = format!("hosted {hosted}, dies {dies}, edited after {edited}");
        let mut r = playing(hosted, "export");
        r.cmd("track.new", json!({"kind": "audio", "name": "Unsaved"}));
        pump(&mut r, 10);
        let export = json!({"dir": r.dir.join("Stems").to_string_lossy(), "paths": ["main"], "start": 0, "end": 4_800_000});
        r.t.app.finish.path_job = Some(transit_engine::cmd::bounce_paths_job(&r.t.app.engine, &export).unwrap());
        if dies {
            lose_the_output(&mut r);
        }
        if edited {
            r.cmd("track.new", json!({"kind": "audio", "name": "After"}));
        }
        r.t.app.request_close();
        assert!(matches!(r.t.app.dialog, Some(crate::Dialog::QuitRendering { dirty: true, .. })), "{what}");
        r.t.frames(2);
        let wanted = format!("Your changes are lost if you don't save them.{}", if warns { SENTENCE } else { "" });
        assert_eq!(quit_detail(&r), wanted, "{what}");
        if !dies {
            pump(&mut r, 2);
        }
        r.t.app.answer_quit_question(crate::chrome::Choice::Default);
        assert!(r.t.app.quit_requested && !r.t.app.engine.is_dirty(), "{what}: saved, then quit: {}", r.t.app.status.last_text());
        assert_eq!(r.t.app.status.last_text().contains(crate::host::SAVED_WITH_STORED_STATES), warns, "{what}");
    }
}

/// Quit while a freeze runs, which plays the document itself: its plug-ins are not read under it. The
/// sentence is there when the save after the cancel could not read them, and comes when the freeze ends
/// under the question, which edits the session.
#[test]
fn quitting_during_a_freeze_says_when_plugin_settings_may_not_be_saved() {
    let _hosted = ExportsHostGains::new();
    for dies in [true, false] {
        let mut r = playing(true, "freeze");
        r.cmd("track.new", json!({"kind": "audio", "name": "Unsaved"}));
        pump(&mut r, 10);
        let s = r.t.app.engine.session_mut();
        let bed = s.tracks.iter().find(|t| t.name == "Bed").unwrap().id;
        let (source, id) = (transit_model::SourceId(900), s.new_clip_id());
        let audio = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800_000]] };
        s.pool.insert(source, std::sync::Arc::new(transit_model::SourceAudio::new(audio)));
        s.track_mut(bed).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::audio(id, "bed", source, 0, 0, 4_800_000));
        pump(&mut r, 10);
        // A freeze starts only from a document that the plug-ins belong to.
        r.cmd("track.new", json!({"kind": "audio", "name": "Late"}));
        r.t.app.toggle_freeze(bed).expect_err("no block has taken the edit");
        pump(&mut r, 10);
        r.t.app.toggle_freeze(bed).unwrap();
        assert!(r.t.app.finish.render.is_some(), "{}", r.t.app.status);
        if dies {
            assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
        }
        let before = r.t.app.engine.session_arc();
        r.t.app.request_close();
        assert!(std::sync::Arc::ptr_eq(&before, &r.t.app.engine.session_arc()), "nothing is read into the session under a freeze");
        let ask = |r: &mut Rig| {
            r.t.app.look_for_stored_states();
            crate::closing::quit_question_ask(&r.t.app).unwrap().detail.unwrap()
        };
        assert!(r.t.app.finish.render.is_some() && !ask(&mut r).ends_with(SENTENCE), "the plug-ins are still this document's");
        for _ in 0..WATCHDOG {
            if r.t.app.finish.render.is_none() {
                break;
            }
            if dies { r.t.frames(1) } else { pump(&mut r, 1) }
        }
        assert!(r.t.app.engine.session().track(bed).unwrap().freeze.is_some(), "{}", r.t.app.status);
        if dies {
            r.t.frames(3)
        } else {
            pump(&mut r, 3)
        }
        let wanted = format!("Your changes are lost if you don't save them.{}", if dies { SENTENCE } else { "" });
        assert_eq!(quit_detail(&r), wanted, "dies {dies}: after the freeze");
    }
}

/// New, asked for while an automation pass writes: the question waits for the pass, whose last points are
/// an edit the dead output never takes. What it says is what is true when it shows.
#[test]
fn a_question_that_waited_for_an_automation_pass_says_what_is_true_when_it_shows() {
    for dies in [true, false] {
        let mut r = playing(true, "pass");
        r.cmd("transport.stop", json!({}));
        pump(&mut r, 5);
        let take = r.take;
        r.t.app.set_automation_mode(take, transit_model::AutomationMode::Write).unwrap();
        pump(&mut r, 5);
        r.cmd("transport.play", json!({}));
        pump(&mut r, 20);
        assert!(crate::automation::unfinished(&r.t.app), "a pass is writing");
        if dies {
            assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
        }
        r.t.app.run_or_ask("session.new", json!({}));
        assert!(matches!(r.t.app.dialog, Some(crate::Dialog::SaveChanges { .. })), "dies {dies}");
        assert_eq!(r.t.app.player_requests.saves_stored_states, None, "not looked for under the pass");
        let shown = |r: &Rig| crate::chrome::modal_layout(&r.t.ctx, egui::Id::new("save_changes")).and_then(|l| l.detail_text);
        for _ in 0..WATCHDOG {
            if dies {
                r.t.frames(1)
            } else {
                pump(&mut r, 1)
            }
            if shown(&r).is_some() {
                break;
            }
        }
        assert!(!crate::automation::unfinished(&r.t.app), "dies {dies}: the pass has ended");
        let wanted = format!("Your changes are lost if you don't save them.{}", if dies { SENTENCE } else { "" });
        assert_eq!(shown(&r), Some(wanted), "dies {dies}");
        if !dies {
            pump(&mut r, 2);
        }
        assert!(r.t.app.save(), "{}", r.t.app.status.last_text());
        assert_eq!(r.t.app.status.last_text().contains(crate::host::SAVED_WITH_STORED_STATES), dies, "what the save says agrees");
    }
}
