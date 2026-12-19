# ASIO backend provenance

What `crates/audio-asio` (`transit-audio-asio`) is made of, how its interface declarations were
checked, and what we do not claim. Design notes: [`asio-backend.md`](asio-backend.md).

## What the crate contains

- Rust only. The crate does not include, compile, link or download any part of the Steinberg ASIO
  SDK; its build needs no SDK, C++, bindgen or LLVM (`crates/audio-asio/Cargo.toml`).
- `src/abi.rs`: the ASIO structure layouts, constants, sample types and the `IASIO` method order,
  declared by hand in Rust.
- Everything else: the host that loads drivers and runs their streams.

## How the interface declarations were checked

- Compile-time `size_of` and `offset_of` assertions in `src/abi.rs` pin every field and vtable slot.
- During development the layouts were cross-checked against the layout tests of cpal's `asio-sys`
  bindings, which bindgen generates from Steinberg's headers, and against cpal's hand-written
  bindings. The SDK version behind those generated bindings was not recorded. The crate does not
  depend on `asio-sys`.

## What is transit's own design

Driver hosting (one STA host thread with a message-only window), threading, callbacks, timing,
sample conversion, the watchdog and teardown. They are written against Windows COM and Win32 and
were reviewed slice by slice.

## Unsafe containment

- All `unsafe` is in `src/com.rs` and `src/callback.rs`, plus the test double `src/com_fake.rs`.
- Every block carries a `// SAFETY:` comment. Clippy's `undocumented_unsafe_blocks` and
  `missing_safety_doc` are denied, and CI runs clippy with `-D warnings` on Windows.
  `unsafe_op_in_unsafe_fn` is forbidden. `cargo xtask layers` fails any crate outside the unsafe
  allowlist that relaxes the workspace's `unsafe_code = "forbid"` ([`unsafe.md`](unsafe.md)).
- Tests drive the same wrapper through a fake vtable in CI on Windows. The hardware tests are
  ignored by default and run by hand.
- No Miri or sanitizer runs on this crate.

## What we do not claim

- This is not a clean-room implementation: the declarations were checked against material
  generated from Steinberg's headers.
- This page makes no statement about licensing obligations. For those, consult Steinberg's terms.

ASIO is a registered trademark of Steinberg Media Technologies GmbH.
