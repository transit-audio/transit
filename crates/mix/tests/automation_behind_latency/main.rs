//! Written automation behind latency: a lane is read, and a hand move stamped, at the audio it was
//! drawn against, whatever the latency before the stage.

#[path = "../support/aux_lanes.rs"]
mod aux;
#[path = "../support/latent_automation.rs"]
mod fixture;

mod latent_automation;
mod latent_aux_lanes;
mod latent_live_state;
mod latent_tempo;
mod latent_write_stamps;
