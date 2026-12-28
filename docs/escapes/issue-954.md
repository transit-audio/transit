# A notice took the place of a refused recording start on the status line, and a test's wait ended the recording it watched (#954)

1. **Failure.** `a_start_refused_at_the_latch_is_reported_with_its_reason`
   (`crates/ui-studio/src/audio_devices/hardware_return_placement_tests.rs`) failed once on a loaded
   machine: "a refused start does not end the recording". Behind it was a defect a musician can meet.
   While a take records whose start could not be placed, the status line could say only that
   automation writing is unavailable on the track, and nothing said before Stop that the take would
   not be placed. No audio was lost, and Stop's report was complete.
2. **Mechanism.** Two causes. In the product, `watch_input` (`crates/ui-studio/src/host/reconnect.rs`)
   takes the refusal from the recorder once and wrote it once to the status line, whose one message
   every later notice of the recording replaced: the automation notice
   (`crates/ui-studio/src/automation/shifted.rs`), which can come later in the same frame, and the
   lost-input figure. In the test rig, every host frame moves the stall watchdogs' clock by one
   driver block, also a frame that delivers none. The test waited for the refusal's text with such
   frames, so after 375 of them the product rightly ended the recording as a silent device's. That
   happens when the refusal was replaced before the wait began, or when the take writer runs late.
3. **Why checks missed it.** The refusal and the automation notice were each tested alone. In an
   unloaded run the notice comes first and the refusal a few frames later, so the line that stays was
   the right one. The wait used `transit_rt::testing::stall::until`, as the rule for waits asks, and
   the frame limit inside it was not visible at the wait.
4. **Regression tests.** In the same file, with the order forced and no thread left to chance:
   `a_refused_start_stays_said_beside_the_automation_notice_of_its_own_frame`,
   `a_refused_start_stays_said_when_the_fader_is_moved_until_its_recording_ends`,
   `a_refused_start_stays_said_when_the_input_loses_audio`,
   `a_refused_start_stays_said_beside_the_notes_the_midi_output_withheld`,
   `a_refused_start_stays_said_beside_a_commands_answer`,
   `a_refused_start_is_in_view_for_its_whole_recording_whatever_the_line_says` (the rule: any write,
   clear or aging out) and `a_wait_for_the_take_writer_never_ends_the_recording`. All seven failed by
   assertion before their fix.
5. **Gate class.** E49, a test whose outcome thread timing decides, in a new form: a wait whose own
   steps move a clock that ends what it waits for. A rig that steps a watchdog's clock leaves it
   standing in frames that only wait for a thread
   (`crates/ui-studio/src/audio_devices/placement_rig.rs`, `wait_for_a_thread`). On the product side:
   a fact of a recording that is said once and stays true is kept by the status line until the
   recording ends and put before every other text in one place (`StatusLine::line`,
   `crates/ui-studio/src/host/lifecycle/status_line.rs`), so no writer has to know of it.
6. **Protocol change, owner, blind spot.** No new rule in the gates; the maintainer owns both tests and
   helper. Blind spots: nothing rejects a new wait that steps plain rig frames, so it is found by
   review; and code that shows or tests the line through `StatusLine::shown` or `last_text`, which are
   the writer's own text, does not see the kept sentence.
