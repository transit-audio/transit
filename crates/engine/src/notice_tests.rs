//! The notice model's rules (the maintainer's notification direction and its corrections,
//! 2026-12-15): identity kept under grouping, read / dismissed / resolved independent, only a
//! condition resolves, the grouped count equals the events, a summary never truncates its headline
//! or count away, no class id in any musician-facing text.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

const FAILED: Class =
    Class { id: ClassId("test.recording.failed"), tier: Tier::Attention, kind: Kind::Fact, headline: "Recording failed", rank: 1, plural: "takes" };
const ESTIMATE: Class =
    Class { id: ClassId("test.recording.estimate"), tier: Tier::Attention, kind: Kind::Fact, headline: "Timing estimated", rank: 3, plural: "takes" };
const OFFLINE: Class = Class {
    id: ClassId("test.device.offline"),
    tier: Tier::Attention,
    kind: Kind::Condition,
    headline: "Device disconnected",
    rank: 1,
    plural: "times",
};
const NOTED: Class = Class { id: ClassId("test.routine.noted"), tier: Tier::Routine, kind: Kind::Fact, headline: "Noted", rank: 9, plural: "times" };
/// Every class these tests say.
const CLASSES: [Class; 4] = [FAILED, ESTIMATE, OFFLINE, NOTED];

fn track(id: u64, name: &str) -> Subject {
    Subject::Track { id: TrackId(id), name: name.to_string() }
}

/// Two recording failures on Bass in two passes are two events: grouped by class they stay two
/// (count 2, each with its own id and pass), Bass named once with its two takes; the full text has
/// both.
#[test]
fn two_failures_on_one_track_in_two_passes_are_two_events() {
    let mut log = NoticeLog::new(16);
    let a = log.say(FAILED, Occurrence::LocalPass(1), track(2, "Bass"), "The take on Bass could not be written.", 10);
    let b = log.say(FAILED, Occurrence::LocalPass(2), track(2, "Bass"), "The take on Bass could not be written.", 20);
    assert_ne!(a, b);
    assert_eq!(log.events().count(), 2);
    let groups = grouped(log.events());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].count(), 2);
    assert_eq!(
        groups[0].events.iter().map(|e| (e.id, e.occurrence)).collect::<Vec<_>>(),
        [(a, Occurrence::LocalPass(1)), (b, Occurrence::LocalPass(2))]
    );
    assert_eq!(groups[0].subjects(), [(&track(2, "Bass"), 2)]);
    assert_eq!(summary(&groups[0]), "Recording failed (2): Bass (2 takes)");
    assert_eq!(full_text(&groups[0]).lines().filter(|l| l.starts_with("Bass: ")).count(), 2, "both events in the full text");
    // Reading one leaves the other unread: they are two events.
    assert!(log.mark_read(a));
    assert!(log.get(a).unwrap().read() && !log.get(b).unwrap().read());
}

/// Every combination of read, dismissed and resolved is reachable, in every order the three
/// setters can run, and each setter touches only its own property; dismissal lives on the
/// presentation, never on the event (a second surface does not see the first's dismissal).
#[test]
fn read_dismissed_and_resolved_are_independent() {
    const ORDERS: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    for k in 0..8 {
        let want = [k & 1 != 0, k & 2 != 0, k & 4 != 0];
        for order in ORDERS {
            let mut log = NoticeLog::new(4);
            let mut toasts = Presentation::default();
            let other = Presentation::default();
            let id = log.say(OFFLINE, Occurrence::Device(1), Subject::Device("Interface".into()), "The audio interface is disconnected.", 1);
            let state = |log: &NoticeLog, toasts: &Presentation| {
                let e = log.get(id).unwrap();
                [e.read(), toasts.dismissed(id), e.resolved()]
            };
            for step in order.into_iter().filter(|&s| want[s]) {
                let before = state(&log, &toasts);
                match step {
                    0 => assert!(log.mark_read(id)),
                    1 => toasts.dismiss(id),
                    _ => assert_eq!(log.resolve(id), Ok(())),
                }
                let after = state(&log, &toasts);
                for p in 0..3 {
                    let expected = if p == step { true } else { before[p] };
                    assert_eq!(after[p], expected, "setter {step} changed property {p} (combination {want:?}, order {order:?})");
                }
            }
            assert_eq!(state(&log, &toasts), want, "order {order:?}");
            assert!(!other.dismissed(id), "a dismissal is one presentation's, never the event's");
        }
    }
}

/// Only a condition resolves: a fact is refused and stays as it was; an unknown id is refused.
#[test]
fn only_a_condition_resolves() {
    let mut log = NoticeLog::new(4);
    let fact = log.say(FAILED, Occurrence::LocalPass(1), track(1, "Vox"), "The take on Vox could not be written.", 1);
    assert_eq!(log.resolve(fact), Err(ResolveError::Fact));
    assert!(!log.get(fact).unwrap().resolved() && !log.get(fact).unwrap().read());
    let condition = log.say(OFFLINE, Occurrence::Device(1), Subject::Device("Interface".into()), "Disconnected.", 2);
    assert_eq!(log.resolve(condition), Ok(()));
    assert!(log.get(condition).unwrap().resolved());
    assert_eq!(log.resolve(EventId(99)), Err(ResolveError::Unknown));
}

/// The grouped view's counts are the numbers of events of each class and add up to all of them,
/// whatever the mix of classes, subjects and passes; worst rank first.
#[test]
fn the_grouped_count_equals_the_number_of_events() {
    let mut log = NoticeLog::new(64);
    let mut per_class = [0usize; 4];
    for k in 0..40u64 {
        let c = usize::try_from(k % 4).unwrap();
        per_class[c] += 1;
        log.say(CLASSES[c], Occurrence::LocalPass(k / 5), track(k % 3, &format!("Track {}", k % 3)), "Reason.", k);
    }
    let groups = grouped(log.events());
    assert_eq!(groups.iter().map(Group::count).sum::<usize>(), 40);
    for g in &groups {
        let c = CLASSES.iter().position(|c| c.id == g.class.id).unwrap();
        assert_eq!(g.count(), per_class[c], "{}", g.class.headline);
        assert_eq!(g.subjects().iter().map(|(_, n)| n).sum::<usize>(), g.count());
    }
    assert!(groups.windows(2).all(|w| w[0].class.rank <= w[1].class.rank), "worst first");
}

/// Many tracks: the summary still says the headline and how many, and names two tracks then counts
/// the rest; the full text names every track with its reason. At every number of subjects from 1
/// to 40 the summary starts with the headline and carries the count.
#[test]
fn a_summary_keeps_its_headline_and_count_however_many_subjects() {
    for n in 1..=40u64 {
        let mut log = NoticeLog::new(64);
        for k in 0..n {
            log.say(FAILED, Occurrence::LocalPass(1), track(k, &format!("Track {k}")), format!("The take on Track {k} could not be written."), k);
        }
        let groups = grouped(log.events());
        let s = summary(&groups[0]);
        assert!(s.starts_with("Recording failed"), "{s}");
        if n > 1 {
            assert!(s.contains(&format!("({n})")), "the count: {s}");
        }
        if n > 3 {
            assert!(s.ends_with(&format!("Track 0, Track 1 and {} more", n - 2)), "{s}");
        }
        let full = full_text(&groups[0]);
        for k in 0..n {
            assert!(full.contains(&format!("Track {k}: The take on Track {k} could not be written.")), "{full}");
        }
    }
}

/// No class id appears in any musician-facing text the model makes (summary, summary line, full
/// text, report), for every class, alone and together, at every number of events from one to five
/// (each shape of summary: one event, several, past the names it lists).
#[test]
fn no_class_id_in_any_musician_facing_text() {
    for n in 1..=5u64 {
        let mut log = NoticeLog::new(64);
        for (k, class) in CLASSES.iter().enumerate() {
            for t in 0..n {
                log.say(*class, Occurrence::LocalPass(1), track(t, &format!("Track {t}")), "The take was kept.", u64::try_from(k).unwrap());
            }
        }
        let groups = grouped(log.events());
        let mut texts: Vec<String> = groups.iter().map(summary).chain(groups.iter().map(full_text)).collect();
        texts.push(summary_line(&groups));
        texts.push(report(log.events()));
        for class in CLASSES {
            for t in &texts {
                assert!(!t.contains(class.id.0), "{} in: {t}", class.id.0);
            }
        }
    }
}

/// The log is bounded: the oldest leaves first and is counted; ids are never reused.
#[test]
fn the_log_is_bounded_and_counts_what_left() {
    let mut log = NoticeLog::new(3);
    let ids: Vec<EventId> = (0..5).map(|k| log.say(FAILED, Occurrence::LocalPass(k), track(1, "Vox"), "x", k)).collect();
    assert_eq!(log.events().count(), 3);
    assert_eq!(log.evicted(), 2);
    assert!(log.get(ids[0]).is_none() && log.get(ids[4]).is_some());
    assert_eq!(log.since(ids[3]).count(), 2);
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
}
