//! Signal timing is the same serially and through the render workers. These files switch the
//! process-wide render paths, so every render in this binary runs under [`ONE_AT_A_TIME`].

mod click_alignment;
mod gain_reduction;

/// The render switches (`MixEngine::force_serial`, `force_graph`) are process-wide: one render at a
/// time, as the repository's other worker tests do (`render_workers.rs`, `render_graph.rs`), so a
/// worker-count test never renders serially because another test switched the path.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
