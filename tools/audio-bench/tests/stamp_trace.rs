//! `--stamp-trace` on `FakeBackend`: the rows, the header and the trailer of a capture, and the
//! drop count of a full ring. No device is opened; the fake is pumped in virtual time.
#![forbid(unsafe_code)]

use audio_bench::session::Request;
use audio_bench::trace::{self, Collected, Sink};
use audio_bench::{Config, Kind, fake::Script};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use transit_audio_backend as ab;
use transit_playback::device_clock::stamp_trace::{COLUMNS, Row};

fn config(seconds: f64) -> Config {
    Config {
        kind: Kind::Fake,
        system: None,
        request: Request {
            device: None,
            in_device: None,
            rate: 48_000,
            period: Some(64),
            loopback: false,
            mode: ab::Mode::Shared,
            in_mode: None,
            out_ch: 1,
            in_ch: 1,
        },
        seconds,
        fake: Script { seconds: 0.0, jitter_us: 0, gap_at_s: None, burst: false, delay_frames: 0 },
        out: None,
        settings: None,
    }
}

fn rows_of(text: &str) -> Vec<Row> {
    text.lines().filter(|l| !l.starts_with('#')).map(|l| Row::parse(l).unwrap_or_else(|e| panic!("{l}: {e}"))).collect()
}

#[test]
fn a_one_second_fake_capture_writes_every_callback_the_header_and_the_trailer() {
    let capture = trace::run(&config(1.0), &trace::Options::default()).expect("the fake capture");
    let text = capture.file_text();
    let rows = rows_of(&text);
    // 48000 Hz in blocks of 64 frames: 750 callbacks each way.
    for direction in [ab::Direction::Input, ab::Direction::Output] {
        let own: Vec<&Row> = rows.iter().filter(|r| r.direction == direction).collect();
        assert_eq!(own.len(), 750, "{direction:?}");
        for (i, row) in own.iter().enumerate() {
            assert_eq!((row.open, row.index, row.first_frame, row.frames, row.nominal_rate), (0, i as u64, i as u64 * 64, 64, 48_000));
            assert_eq!(row.stamp.quality, ab::Quality::Arrival);
        }
    }
    assert_eq!(rows.len(), 1500);
    for wanted in [
        "# transit_version=",
        "# build=",
        "# backend=fake",
        "# os_family=",
        "# output_device=",
        "# input_device=",
        "# sample_rate_hz=48000",
        "# capture_seconds=1",
    ] {
        assert!(text.lines().any(|l| l.starts_with(wanted)), "header lacks {wanted}:\n{}", &text[..text.len().min(1200)]);
    }
    assert!(text.lines().any(|l| l == format!("# {COLUMNS}")));
    assert_eq!(text.lines().last(), Some("# trailer: rows_input=750 rows_output=750 dropped_input=0 dropped_output=0 stream_errors=0 interrupted=0"));
    assert_eq!(capture.collected.dropped, [0, 0]);
    assert_eq!(capture.collected.max_phase_jump_ns, 0, "the fake stamps arrival as backend time: no phase moves");
    let summary = capture.summary();
    assert!(summary.starts_with("stamp trace (build "), "{summary}");
    assert!(summary.contains("input 750 callbacks, output 750 callbacks, dropped 0"), "{summary}");
}

#[test]
fn the_file_names_no_user_machine_or_path() {
    let capture = trace::run(&config(0.2), &trace::Options::default()).expect("the fake capture");
    let text = capture.file_text().to_lowercase();
    let mut checked = 0;
    for name in ["USER", "USERNAME", "COMPUTERNAME", "HOSTNAME", "LOGNAME"] {
        // A value shorter than four characters would match ordinary header words.
        if let Some(value) = std::env::var(name).ok().filter(|v| v.len() >= 4) {
            assert!(!text.contains(&value.to_lowercase()), "the file holds the value of ${name}");
            checked += 1;
        }
    }
    for home in [std::env::var("HOME"), std::env::var("USERPROFILE"), std::env::var("APPDATA")].into_iter().flatten().filter(|v| v.len() >= 4) {
        assert!(!text.contains(&home.to_lowercase()), "the file holds a home path");
        checked += 1;
    }
    eprintln!("identity values checked: {checked}");
}

/// A ring that is never drained counts what it could not take, and the trailer says so.
#[test]
fn a_full_ring_counts_its_drops_and_the_trailer_reports_them() {
    let rate = Arc::new(AtomicU32::new(48_000));
    let (mut input, input_sink) = trace::lane(ab::Direction::Input, 4, Arc::clone(&rate));
    let (mut output, output_sink) = trace::lane(ab::Direction::Output, 8, rate);
    let stamp = |i: u64| ab::Stamp {
        host_callback_ns: 1_000_000 * i,
        backend_callback_ns: 1_000_000 * i as i64,
        backend_frame_ns: 0,
        quality: ab::Quality::Arrival,
        offset_uncertainty_ns: None,
    };
    for i in 0..10 {
        input.record(stamp(i), 64);
    }
    for i in 0..3 {
        output.record(stamp(i), 64);
    }
    let mut sinks: [Sink; 2] = [input_sink, output_sink];
    let mut collected = Collected::default();
    assert!(collected.drain(&mut sinks));
    collected.finish(&sinks);
    assert_eq!((collected.rows, collected.dropped), ([4, 3], [6, 0]));
    assert_eq!(collected.trailer(), "# trailer: rows_input=4 rows_output=3 dropped_input=6 dropped_output=0 stream_errors=0 interrupted=0");
    // The index counts the callbacks the ring dropped; the kept ones are the first four.
    let kept = rows_of(&collected.text);
    assert_eq!(kept.iter().filter(|r| r.direction == ab::Direction::Input).map(|r| r.index).collect::<Vec<_>>(), [0, 1, 2, 3]);
    // A callback after the drain is kept again and carries the true index.
    input.record(stamp(10), 64);
    collected.drain(&mut sinks);
    assert_eq!(rows_of(&collected.text).last().map(|r| (r.index, r.first_frame)), Some((10, 640)));
}

#[test]
fn the_phase_jump_is_the_largest_change_between_adjacent_callbacks() {
    let rate = Arc::new(AtomicU32::new(48_000));
    let (mut lane, sink) = trace::lane(ab::Direction::Input, 16, Arc::clone(&rate));
    let (_unused, other) = trace::lane(ab::Direction::Output, 4, rate);
    let at = |host: u64, backend: i64| ab::Stamp {
        host_callback_ns: host,
        backend_callback_ns: backend,
        backend_frame_ns: backend,
        quality: ab::Quality::BackendEstimate,
        offset_uncertainty_ns: None,
    };
    // phase = host - backend: 1000, 1000, 3500 (a 2.5 us step), 3400.
    for stamp in [at(1_000, 0), at(2_000_000 + 1_000, 2_000_000), at(4_000_000 + 3_500, 4_000_000), at(6_000_000 + 3_400, 6_000_000)] {
        lane.record(stamp, 64);
    }
    let mut collected = Collected::default();
    collected.drain(&mut [sink, other]);
    assert_eq!(collected.max_phase_jump_ns, 2_500);
}

#[test]
fn the_linux_route_is_read_from_the_device_name_only() {
    assert!(trace::linux_route("hw:CARD=USB,DEV=0").contains("hardware"));
    assert!(trace::linux_route("plughw:CARD=USB,DEV=0").contains("plug converter"));
    assert!(trace::linux_route("pipewire").contains("sound-server"));
    assert!(trace::linux_route("default").contains("default plug"));
    assert!(trace::linux_route("Focusrite USB ASIO").contains("unknown"));
}

/// A stream fault in the middle of a run (an unplugged interface) still gives the file: the rows
/// captured so far, and a trailer that says the stream faulted.
#[test]
fn a_stream_error_mid_run_still_writes_the_rows_and_marks_the_trailer() {
    let mut config = config(1.0);
    config.request.loopback = true;
    let fake = audio_bench::fake::backend(&config.request, 64);
    let script = Script { seconds: 0.5, ..config.fake.clone() };
    let handle = fake.clone();
    let capture = trace::capture_on(Kind::Fake, &fake, &config.request, 1.0, &trace::Options::default(), &mut || {
        audio_bench::fake::drive(&handle, &config.request, 64, &script)?;
        assert!(handle.inject_error(ab::Direction::Input, ab::StreamError::DeviceNotAvailable));
        assert!(handle.inject_error(ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
        Ok(())
    })
    .expect("the capture still ends Ok");
    let text = capture.file_text();
    let rows = rows_of(&text);
    assert_eq!(rows.len(), 2 * 375, "the rows captured before the fault are all there");
    assert_eq!(capture.collected.stream_errors, 2);
    assert_eq!(text.lines().last(), Some("# trailer: rows_input=375 rows_output=375 dropped_input=0 dropped_output=0 stream_errors=2 interrupted=0"));
    assert!(capture.summary().contains("stream errors 2"));
}

#[test]
fn the_condition_is_written_from_a_fixed_list() {
    let options = trace::Options { condition: "device-change".parse().unwrap(), ..Default::default() };
    let capture = trace::run(&config(0.1), &options).expect("the fake capture");
    assert!(capture.file_text().lines().any(|l| l == "# condition=device-change"));
    for text in ["", "Derek", "idle ", "IDLE"] {
        assert!(text.parse::<trace::Condition>().is_err(), "{text:?}");
    }
}

/// The commit in the header, the summary line and `--version` come from one place.
#[test]
fn the_build_commit_is_one_value_in_the_header_the_summary_and_the_version_line() {
    let capture = trace::run(&config(0.1), &trace::Options::default()).expect("the fake capture");
    assert!(!audio_bench::BUILD.is_empty());
    assert!(capture.file_text().lines().any(|l| l == format!("# build={}", audio_bench::BUILD)));
    assert!(capture.summary().contains(&format!("(build {})", audio_bench::BUILD)));
    assert!(audio_bench::version_line().ends_with(&format!("({})", audio_bench::BUILD)));
}

/// Where a backend opens the input paired with the output (native WASAPI), the header names that
/// input, not the output endpoint.
#[test]
fn the_header_names_the_input_the_stream_opened_when_it_is_paired() {
    let mut config = config(0.2);
    config.request.loopback = true;
    let fake = audio_bench::fake::backend(&config.request, 64);
    fake.pair_capture(Some(("paired-id", "Line In (Paired)")));
    let script = Script { seconds: 0.2, ..config.fake.clone() };
    let handle = fake.clone();
    let capture = trace::capture_on(Kind::Fake, &fake, &config.request, 0.2, &trace::Options::default(), &mut || {
        audio_bench::fake::drive(&handle, &config.request, 64, &script)
    })
    .expect("the capture");
    let text = capture.file_text();
    assert!(text.lines().any(|l| l == "# input_device=Line In (Paired)"), "{}", &text[..text.len().min(900)]);
}

#[test]
fn the_header_says_how_to_read_the_rows() {
    let capture = trace::run(&config(0.1), &trace::Options::default()).expect("the fake capture");
    let text = capture.file_text();
    for wanted in ["not in time order", "Uncalibrated", "The output plays silence", "frames=0"] {
        assert!(text.lines().any(|l| l.starts_with('#') && l.contains(wanted)), "header lacks {wanted}");
    }
}

/// Ctrl+C ends the wait and the file is still written, marked in the trailer and the summary.
#[test]
fn an_interrupted_capture_still_writes_the_file_and_says_so() {
    use audio_bench::midi_roundtrip::Interrupt;
    let interrupt = Arc::new(Interrupt::default());
    // An hour: a wait that ignored the interrupt would not return.
    assert!(!interrupt.stopped());
    interrupt.ctrl_c();
    assert!(trace::wait_or_interrupt(std::time::Duration::from_secs(3600), Some(&interrupt)));
    assert!(!trace::wait_or_interrupt(std::time::Duration::ZERO, None));
    let options = trace::Options { interrupt: Some(interrupt), ..Default::default() };
    let capture = trace::run(&config(0.2), &options).expect("the fake capture");
    assert!(capture.collected.interrupted);
    assert!(capture.file_text().lines().last().is_some_and(|l| l.ends_with("interrupted=1")));
    assert!(capture.summary().contains("ended early by Ctrl+C"));
}

fn run_line(line: &str) -> trace::Capture {
    let args = line.split_whitespace().map(str::to_string);
    let Ok(audio_bench::cli::Command::StampTrace { config, condition, .. }) = audio_bench::cli::parse(args) else { panic!("did not parse: {line}") };
    trace::run(&Config { seconds: 0.2, ..config }, &trace::Options { condition, ..Default::default() }).expect("the fake capture")
}

/// `--stamp-trace` with nothing else takes transit's default rate and the driver's period; the header says so.
#[test]
fn a_capture_without_settings_uses_the_defaults_and_says_so() {
    let capture = run_line("--backend fake --stamp-trace t.csv");
    let text = capture.file_text();
    let rows = rows_of(&text);
    assert!(rows.iter().all(|r| r.nominal_rate == trace::FAKE_DEFAULT_RATE && r.frames == 64), "the fake's reported defaults");
    for wanted in [
        "# sample_rate_hz=48000 (rate_source=transit-default)",
        "# requested_period_frames=driver default (period_source=default)",
        "# mode=Shared (mode_source=default)",
        "# device_source: output=default input=default",
        "# condition=idle",
    ] {
        assert!(text.lines().any(|l| l == wanted), "header lacks {wanted}");
    }
}

#[test]
fn explicit_flags_override_the_defaults_and_the_header_says_given() {
    let capture = run_line("--backend fake --stamp-trace t.csv --rate 44100 --period 128 --condition load");
    let text = capture.file_text();
    let rows = rows_of(&text);
    assert!(rows.iter().all(|r| r.nominal_rate == 44_100 && r.frames == 128));
    for wanted in ["# sample_rate_hz=44100 (rate_source=given)", "# requested_period_frames=128 (period_source=given)", "# condition=load"] {
        assert!(text.lines().any(|l| l == wanted), "header lacks {wanted}");
    }
}

#[test]
fn asio_without_a_driver_name_says_which_flag_to_add() {
    let args = "--backend asio --stamp-trace t.csv".split_whitespace().map(str::to_string);
    let Ok(audio_bench::cli::Command::StampTrace { config, .. }) = audio_bench::cli::parse(args) else { panic!("did not parse") };
    let error = trace::run(&config, &trace::Options::default()).unwrap_err();
    assert!(error.contains("--device") && error.contains("--list-devices --system ASIO"), "{error}");
    assert_eq!(error.lines().count(), 1, "one line");
}

/// The fake of a device that runs at `own` Hz and opens at `supported` (a real device's plan).
fn device(own: u32, supported: &[u32]) -> ab::fake::FakeBackend {
    let format = ab::Format::new(own, 2, ab::SampleFormat::F32);
    let attempt =
        ab::OpenRequest { format, period: ab::Period::Frames(64), mode: ab::Mode::Shared, origin: ab::HostOrigin::default(), calibration: None };
    ab::fake::FakeBackend::new(format).with_attempts(vec![attempt]).with_capture(2, false).with_device_rates(own, supported)
}

/// A capture of `fake` for one tenth of a second; `rate` 0 is "not given", as the CLI passes it.
fn capture_of(fake: &ab::fake::FakeBackend, rate: u32) -> trace::Capture {
    let mut config = config(0.1);
    (config.request.loopback, config.request.rate, config.request.period) = (true, rate, None);
    let handle = fake.clone();
    let script = Script { seconds: 0.1, ..config.fake.clone() };
    let capture = trace::capture_on(Kind::Fake, fake, &config.request, 0.1, &trace::Options::default(), &mut || {
        // The blocks are paced at the rate the output opened at.
        let opened = handle.opens().iter().find(|(d, _)| *d == ab::Direction::Output).map_or(48_000, |(_, o)| o.format.rate);
        audio_bench::fake::drive(&handle, &Request { rate: opened, period: Some(64), ..config.request.clone() }, 64, &script)
    });
    capture.expect("the fake capture")
}

fn header_line(capture: &trace::Capture, wanted: &str) -> bool {
    capture.file_text().lines().any(|l| l == wanted)
}

/// Without `--rate` the capture asks for 48000 first, whatever the device's own rate is (the fake's
/// plans honor the wish, so a substituted 48000 can no longer hide a wrong default).
#[test]
fn without_a_rate_the_capture_asks_for_48000_first_and_the_header_says_so() {
    let capture = capture_of(&device(44_100, &[44_100, 48_000, 96_000]), 0);
    assert_eq!((capture.opened.render_rate, capture.opened.capture_rate), (48_000, Some(48_000)));
    assert!(header_line(&capture, "# sample_rate_hz=48000 (rate_source=transit-default)"));
    assert!(rows_of(&capture.file_text()).iter().all(|r| r.nominal_rate == 48_000));
}

/// A device that cannot open 48000 runs at its own rate, and the header says `device`.
#[test]
fn a_device_without_48000_runs_at_its_own_rate_and_the_header_says_device() {
    let capture = capture_of(&device(44_100, &[44_100]), 0);
    assert_eq!((capture.opened.render_rate, capture.opened.capture_rate), (44_100, Some(44_100)));
    assert!(header_line(&capture, "# sample_rate_hz=44100 (rate_source=device)"));
    assert!(rows_of(&capture.file_text()).iter().all(|r| r.nominal_rate == 44_100));
}

/// `--rate` is asked as given; the header says `given`, or `given-fallback` when the device opened another.
#[test]
fn a_given_rate_is_asked_and_the_header_says_whether_it_opened() {
    let both = device(48_000, &[44_100, 48_000]);
    let capture = capture_of(&both, 44_100);
    assert_eq!(capture.opened.render_rate, 44_100);
    assert!(header_line(&capture, "# sample_rate_hz=44100 (rate_source=given)"));
    let capture = capture_of(&both, 96_000);
    assert_eq!(capture.opened.render_rate, 48_000);
    assert!(header_line(&capture, "# sample_rate_hz=48000 (rate_source=given-fallback)"));
}

/// The input is asked at the rate the output opened at, as the product does; the other modes still
/// plan the input first, at the requested rate.
#[test]
fn the_input_follows_the_output_rate_in_a_capture_and_not_in_the_other_modes() {
    let split = || device(44_100, &[44_100]).with_input_rates(&[44_100, 48_000]);
    let capture = capture_of(&split(), 0);
    assert_eq!((capture.opened.render_rate, capture.opened.capture_rate), (44_100, Some(44_100)), "the input follows the output");
    let request = Request { rate: 48_000, loopback: true, period: Some(64), ..config(0.1).request };
    let other = audio_bench::session::run_with(&split(), &request, &trace::Recorder::new(8), &mut || Ok(())).expect("the other modes' open");
    assert_eq!((other.render_rate, other.capture_rate), (44_100, Some(48_000)), "the other modes plan the input at the requested rate");
}

/// The header gives the input's rate beside the output's, so an input that opened at another rate is
/// not hidden by `sample_rate_hz`.
#[test]
fn the_header_gives_the_inputs_own_rate_when_it_differs_from_the_outputs() {
    let capture = capture_of(&device(44_100, &[44_100, 48_000]).with_input_rates(&[44_100]), 0);
    assert_eq!((capture.opened.render_rate, capture.opened.capture_rate), (48_000, Some(44_100)));
    assert!(header_line(&capture, "# sample_rate_hz=48000 (rate_source=transit-default)"));
    assert!(header_line(&capture, "# input_sample_rate_hz=44100"));
    let same = capture_of(&device(48_000, &[48_000]), 0);
    assert!(header_line(&same, "# input_sample_rate_hz=48000"));
}

/// An unknown `--device` or `--in-device` is an error that says to list the devices, not a silent
/// fall-back to the default device; a listed name opens.
#[test]
fn an_unknown_device_name_is_a_one_line_error_and_a_listed_one_opens() {
    let fake = device(48_000, &[48_000]);
    let mut config = config(0.1);
    config.request.loopback = true;
    for (output, input) in [(Some("hw:CARD=Nope,DEV=0"), None), (None, Some("Nope"))] {
        let request = Request { device: output.map(str::to_string), in_device: input.map(str::to_string), ..config.request.clone() };
        let error = trace::capture_on(Kind::Fake, &fake, &request, 0.1, &trace::Options::default(), &mut || Ok(())).unwrap_err();
        assert!(error.contains("not a listed device") && error.contains("--list-devices"), "{error}");
        assert_eq!(error.lines().count(), 1, "one line");
        assert!(fake.opens().is_empty(), "nothing was opened");
    }
    let request = Request { device: Some("Fake device".into()), ..config.request.clone() };
    assert!(trace::capture_on(Kind::Fake, &fake, &request, 0.1, &trace::Options::default(), &mut || Ok(())).is_ok());
}
