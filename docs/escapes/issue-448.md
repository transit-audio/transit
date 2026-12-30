# Multiband Dynamics shipped with meters that never moved, and a test asserted it (#448)

1. **Failure.** In v0.8.0 none of the ten meter wells of the Multiband Dynamics window, their clip
   cells or the readouts beside them ever showed anything, bypassed or not. A user saw a finished
   looking panel, heard the device work and took the meters for broken. The README's feature line
   named the meters.
2. **Mechanism.** The panel landed in installments (ADR 0053, Slices). The first registered the device
   and drew each meter as an empty well (`crates/ui-studio/src/multiband_panel/hero.rs`); the slice
   that fills them was not built before the release. The device published its values all along
   (`ScopeHub::band_meters`, `crates/mix/src/scope.rs`), and nothing read them.
3. **Why checks missed it.** The panel's own test asserted the gap as the wanted state: no fill in any
   well and no read of the cells, playing or not. The other tests compared rects with the tokens,
   which an empty well passes. No list tied "registered, so a user can insert it" to "every part of
   its panel works", and the release's reading of the feature line did not either.
4. **Regression tests.** `every_meter_draws_what_the_device_publishes_and_none_moves_while_bypassed`
   (`hero_tests.rs`) goes over every well the panel records, so a well nothing fills fails; it failed
   by assertion before the fix. `rendered_tests.rs` renders a tone through a real strip and reads the
   panel, `meters_tests.rs` pins what each meter draws for known values, and
   `crates/mix/tests/render_equivalence/multiband_meters.rs` holds the publishing side.
   The same release had no control for 20 of the device's 35 parameters (the thresholds, crossovers,
   ratios and times), and a second placeholder test asserted that too;
   `every_parameter_of_the_device_has_one_working_control_with_a_help_entry` (`detail_tests.rs`) now goes over
   the device's own parameter table.
5. **Gate class.** A test that pins a placeholder. A part drawn before it works is asserted by what it
   must do, and that test waits with the part; it is never asserted to do nothing.
6. **Protocol change, owner, blind spot.** A device is registered when its panel is whole, or the
   missing part is not drawn (the rule the Band detail row already followed); the maintainer owns it.
   Blind spot: nothing finds a new test that pins a placeholder in another panel; it takes a reader.
