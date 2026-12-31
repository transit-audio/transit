//! What the workflows say today, copied: a change to one of them fails `cargo xtask ci-filters` until it is made here
//! too. **A change to this file is a change of qualification policy.** Make it on purpose, say why in
//! `docs/contributing/evidence/ci-path-filters.md`, and review it as one.

/// The value of a key of an event.
pub enum Value {
    Text(&'static str),
    /// A path list, pattern by pattern.
    Paths(&'static [&'static str]),
}
use Value::{Paths, Text};

/// What starts a workflow: each event with its keys and their values.
type Events = &'static [(&'static str, &'static [(&'static str, Value)])];

/// What `ci.yml` skips. Each pattern has its row on the page.
const CI_SKIPS: &[&str] = &[
    "docs/adr/**.md",
    "docs/escapes/**.md",
    "docs/known-issues/**.md",
    "docs/releases/**.md",
    "docs/news.toml",
    "docs/contributing/evidence/**.md",
    "docs/design/language/mockups/**.html",
    "docs/design/language/mockups/**/canvas.json",
    "docs/design/*.html",
    ".github/ISSUE_TEMPLATE/**.yml",
];

/// What `indexes.yml` runs on: its inputs, the workflows, and everything `ci.yml` skips.
const INDEXES_RUNS_ON: &[&str] = &[
    "docs/known-issues/**",
    "docs/adr/**",
    "docs/escapes/**",
    "xtask/**",
    ".github/workflows/**",
    "docs/benchmarks/**",
    "docs/contributing/knowledge/**",
    "docs/user-guide.md",
    "docs/releases/**",
    "docs/news.toml",
    "docs/contributing/evidence/**",
    "docs/design/**",
    ".github/ISSUE_TEMPLATE/**",
];

/// What `rt.yml` runs on: the crates its jobs build and the settings they read.
const REALTIME_RUNS_ON: &[&str] = &[
    "crates/au-host/**",
    "crates/audio-asio/**",
    "crates/audio-backend/**",
    "crates/audio-io/**",
    "crates/audio-jack/**",
    "crates/audio-wasapi/**",
    "crates/clap-host/**",
    "crates/dsp/**",
    "crates/granular/**",
    "crates/host-common/**",
    "crates/instrument-core/**",
    "crates/macro-osc/**",
    "crates/math/**",
    "crates/midi-io/**",
    "crates/midi/**",
    "crates/mix/**",
    "crates/modal-voice/**",
    "crates/model/**",
    "crates/modulator/**",
    "crates/multiband-dynamics/**",
    "crates/opus/**",
    "crates/parametric-eq/**",
    "crates/playback/**",
    "crates/plugin-host/**",
    "crates/random-sequencer/**",
    "crates/resample/**",
    "crates/resonator/**",
    "crates/rt/**",
    "crates/sampler-core/**",
    "crates/state-record/**",
    "crates/test-support/**",
    "crates/texture/**",
    "crates/time/**",
    "crates/vst3-host/**",
    "xtask/**",
    "Cargo.toml",
    "**/Cargo.toml",
    "Cargo.lock",
    ".gitattributes",
    ".cargo/**",
    "clippy.toml",
    "rust-toolchain*",
    ".github/workflows/rt.yml",
];

/// What `pages.yml` runs on: the sources of the website and what its pages link to.
const PAGES_RUNS_ON: &[&str] = &["site/**", "README.md", "ATTRIBUTION.md", "docs/**", ".github/workflows/pages.yml"];

/// Exactly what starts the four workflows. An event less, or a key more (`types`, `branches`, another list), can keep
/// a workflow from running.
pub const EVENTS: &[(&str, Events)] = &[
    (
        "ci.yml",
        &[
            ("push", &[("branches", Text("[main]")), ("paths-ignore", Paths(CI_SKIPS))]),
            ("pull_request", &[("paths-ignore", Paths(CI_SKIPS))]),
            ("workflow_dispatch", &[]),
        ],
    ),
    (
        "indexes.yml",
        &[("push", &[("branches", Text("[main]")), ("paths", Paths(INDEXES_RUNS_ON))]), ("pull_request", &[]), ("workflow_dispatch", &[])],
    ),
    (
        "rt.yml",
        &[
            ("push", &[("branches", Text("[main]")), ("tags", Text("[\"v*\"]")), ("paths", Paths(REALTIME_RUNS_ON))]),
            ("pull_request", &[("paths", Paths(REALTIME_RUNS_ON))]),
            ("workflow_dispatch", &[]),
        ],
    ),
    // The website is built after the merge only.
    ("pages.yml", &[("push", &[("branches", Text("[main]")), ("paths", Paths(PAGES_RUNS_ON))]), ("workflow_dispatch", &[])]),
];
