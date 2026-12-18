//! The ordinal coordinates of a write report (the design judgment's D-newtypes ruling: "distinct
//! types for application, source ... and output-effect render ordinals ... the conversions named
//! operations"; the placed ordinal of a shifted take is deferred with shifted writing).
//!
//! Every one counts render samples in playback order since Play (ADR 0058 P.4), so all three hold
//! plausible integers of the same size; what separates them is which sample they name:
//!
//! - [`AppliedOrd`] `r`: the render ordinal at which a stage applied a value (the mix's ordinal
//!   of the sample being rendered).
//! - [`SourceOrd`] `k = r − Δ`: the render ordinal of the material the stage was processing at `r`
//!   (`Δ` the stage's offset, P.5). The strip's source history and the gate's provenance are
//!   looked up by it.
//! - [`OutputOrd`] `q = r + D_after`: the Main output render ordinal that carries the effect of an
//!   application (`D_after` the executed delay after the stage). The converter's consumption and
//!   discards are counted in it.
//!
//! Device output frames are another coordinate and stay outside this module. A conversion between
//! two of these types is a named function; none compares with another or with a bare integer.
//! [`AppliedOrd::get`] and the others give the integer at a boundary with code that counts
//! render ordinals without naming which (the source history, the gate's provenance, tests).

/// Defines one ordinal type: the integer, its arithmetic within the type, no conversion out of it
/// other than `get`.
macro_rules! ordinal {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        ///
        /// The default is [`Self::PLAY_START`].
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(i64);

        impl $name {
            /// The first sample rendered since Play.
            pub const PLAY_START: $name = $name(0);

            /// The ordinal `n`.
            #[must_use]
            pub const fn new(n: i64) -> $name {
                $name(n)
            }

            /// The integer (at a boundary with code that does not name the coordinate).
            #[must_use]
            pub const fn get(self) -> i64 {
                self.0
            }

            /// `n` samples later (earlier for a negative `n`), saturating.
            #[must_use]
            pub const fn plus(self, n: i64) -> $name {
                $name(self.0.saturating_add(n))
            }

            /// The samples from `earlier` to `self`, saturating.
            #[must_use]
            pub const fn since(self, earlier: $name) -> i64 {
                self.0.saturating_sub(earlier.0)
            }
        }
    };
}

ordinal!(
    /// The render ordinal `r` at which a stage applied a value.
    AppliedOrd
);
ordinal!(
    /// The render ordinal `k` of the material a stage processed: `r` less the stage's offset.
    SourceOrd
);
ordinal!(
    /// The Main output render ordinal `q` carrying an application's effect: `r` plus the executed
    /// delay after the stage.
    OutputOrd
);

/// A count of samples as a signed ordinal distance (saturating at the ends).
fn dist(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl SourceOrd {
    /// `k = r − Δ`: the material a stage `delta` behind the render processed at `r`.
    #[must_use]
    pub fn at_stage(r: AppliedOrd, delta: usize) -> SourceOrd {
        SourceOrd(r.0.saturating_sub(dist(delta)))
    }
}

impl OutputOrd {
    /// `q = r + D_after`: where the effect of an application at `r` reaches Main through an
    /// executed delay of `d_after` samples after the stage.
    #[must_use]
    pub fn of_effect(r: AppliedOrd, d_after: usize) -> OutputOrd {
        OutputOrd(r.0.saturating_add(dist(d_after)))
    }
}
