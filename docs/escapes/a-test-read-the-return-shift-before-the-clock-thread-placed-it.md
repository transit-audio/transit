# A hardware return test read the take's shift before the device clock's thread had placed it

1. **Failure.** After commit 890e05e7 landed on main, the macOS job of CI went red.
   `an_active_external_instrument_on_part_of_the_return_places_the_take`
   (`crates/ui-studio/src/audio_devices/hardware_return_placement_tests.rs`) failed intermittently:
   the take's return shift read `None` where `Some(1094)` was expected. Linux and Windows passed,
   and so had the gate branch run before the landing. No user-visible behavior was affected.
2. **Mechanism.** The shift is latched once the interface round trip is known
   (`Recorder::latch_round_trip()`), and the device clock's service thread provides it on its own
   schedule. The test read the shift two host frames after the heard delay was published, and on the
   macOS runner that was sometimes before that thread had run. In the product, at Stop the writer waits for
   placement and the latch is applied when recording finishes, so a take is never read early. The
   test assumed another thread had already run.
3. **Why checks missed it.** The test passed on every run before the landing, the gate branch's
   macOS job included, so the order it depends on was never seen to fail. A fixed count of host frames
   looks like a wait but is not one (E49).
4. **Regression test.** The same test, in the `Instrument::Active` case, now steps host frames
   through `transit_rt::testing::stall::until` until `latch_round_trip()` is `Some`, then reads the
   shift. The failure was reproduced on Windows by temporarily holding the service thread before it
   placed the latch (the hold was not committed): the old test failed, and the new one passes under
   the same hold.
5. **Gate class.** E49: a test never decides its outcome by thread timing. A test that reads state
   another thread produces waits for that state through `transit_rt::testing::stall::until`, not
   for a fixed count of frames, a sleep or a wall-clock bound
   (`docs/contributing/evidence/gates.md`).
6. **Protocol change, owner, blind spot.** No new rule: the E49 rule in `gates.md` applies, and the
   fix follows it. The maintainer owns the gate. Blind spot: `cargo xtask timing` cannot tell a
   fixed frame count that precedes a read of another thread's state from one that does not, so
   other tests of this shape are found by review.
