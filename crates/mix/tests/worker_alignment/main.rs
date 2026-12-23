//! Signal timing is the same serially and through the render workers. These files switch the
//! process-wide render paths, so every render in this binary runs under [`ONE_AT_A_TIME`].

mod click_alignment;
mod gain_reduction;

/// One render at a time: a render never takes the path another test asked for.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
