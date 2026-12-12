//! Code the CLAP and VST3 hosts share (issue #736, package P12): the fade [`gate`] a hosted
//! plug-in's slot uses for blocks the plug-in is not called for, the [`scan_cache`] that
//! remembers what each plug-in file held, the scan's per-class [`probe`] phase (ADR 0064), and
//! the [`audio_buffers`] limits and fallible allocation of a plug-in's audio layout (#298).
//! Safe code only; the format crates keep the FFI.

pub mod audio_buffers;
pub mod child;
pub mod gate;
pub mod oversize;
pub mod probe;
pub mod scan_cache;
