//! Routes in and out of a track: inputs, outputs, sends, hardware inserts and cues change by one undo step, and
//! a refused route changes nothing.

mod hardware_insert;
mod io_live;
mod midi_input;
mod midi_output;
mod route_cycles;
