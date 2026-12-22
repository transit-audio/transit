# A strip pool cell's first lock allocated on the audio thread on macOS, hidden by the allocation gate's warm-up (#874)

1. **Failure.** On macOS the audio callback allocated 64 bytes the first time each strip pool cell
   was used to send a strip to a render worker: in the first callbacks after the workers start, and
   again when a later plan used a new cell (for example after adding a track). Once per cell index,
   never per block. Windows and Linux were not affected. Nothing audible was reported; the rule
   broken is that the audio thread allocates nothing. The mixer's allocation gate for the worker
   graph (`the_callback_allocates_nothing_through_the_graph`) failed once on the macOS x86-64 CI
   runner with `AllocStats { allocs: 3, frees: 0, bytes: 192 }`.
2. **Mechanism.** On macOS std's `Mutex` is a lazily boxed 64-byte `pthread_mutex_t`, made at the
   first `lock` or `try_lock`. The strip pool's cells (`Cells` in `crates/mix/src/strip_pool.rs`,
   one `Mutex<Job>` per strip index) were never locked when the pool was built, so the first lock
   of each was `StripPool::send` on the callback. In the failing run the three keyed dependents
   were not sent during the warm-up (their key sources were busy on stalled workers, so they were
   skipped), and their first send came inside the measured window: three cells, 192 bytes. The CLAP
   host's `HostState.edits` (`crates/clap-host/src/ffi/host.rs`) had the same defect: a plug-in
   that reports a parameter change in its first `process` call made that lock on the audio thread.
3. **Why checks missed it.** The gate renders 200 unmeasured warm-up blocks before it measures.
   Every cell sent during the warm-up is made there, so a first-use allocation is hidden by
   construction and shows only when a scheduling accident delays a strip's first send into the
   window. Windows and Linux CI cannot see it at all: their `Mutex` is a futex with nothing to
   make. The knowledge card's rule (take each lock once at construction) existed, but nothing
   listed the strip pool cells, and no gate measured from the first block.
4. **Regression tests.** `crates/mix/tests/render_graph_first_block.rs` measures the callback from
   the first block after the workers start, with no warm-up, at the host's worker count and at 1, 2,
   3, 4 and 8 workers, and through the adoption of a plan that adds a strip (a cell index no earlier
   plan used). Under the `testing` feature a cell's first lock makes a 64-byte box on every platform,
   as macOS does. Without the fix every case fails on Windows with `AllocStats { allocs: 6, frees: 0,
   bytes: 384 }` in block 0 (six strips), and the adoption case with `allocs: 1, bytes: 64` in its
   first block after the adoption. The plain pool path and the tail graph have the same variant:
   `the_callback_allocates_nothing_with_render_workers_from_the_first_block`
   (`crates/mix/tests/render_workers.rs`) and
   `tail_callback_allocates_and_frees_nothing_from_the_first_block` (`crates/mix/tests/render_tail.rs`),
   which failed without the fix with 6 and 8 allocations of 64 bytes. For the CLAP host,
   `the_first_process_that_reports_an_edit_allocates_nothing`
   (`crates/clap-host/src/ffi/process_first_use_tests.rs`) failed with `allocs: 1, bytes: 64`. The
   fixes take each lock once on the control thread: `StripPool::new` (through
   `Cells::lock_each_once`) and `HostState::default`.
5. **Gate class.** A first-use allocation hidden by an unmeasured warm-up. The rule from now on: an
   allocation gate over a path that takes a lazily made lock has a variant that measures from the
   first block (or first call), and under the test features such a lock is made on first use on
   every platform, so a missing pre-lock fails on every CI runner, not only on macOS. Today three
   locks are emulated: the strip pool cells, the CLAP `edits` queue and playback's press-loss hook
   (#801), with first-block gates for the task graph, the plain pool path, the tail graph and the
   CLAP process call. The other locks the callback takes (the live input ring, the VST3 event list
   and `edits`, the plug-in hosts' `core`) are pre-locked at construction with neither an emulation
   nor a first-block gate of their own.
6. **Protocol change, owner, blind spot.** The audio-thread knowledge card lists the strip pool
   cells and the CLAP `edits` queue, and states the rule that an allocation gate measures from the
   first block too. The mix and plug-in host gates own the tests. Blind spots: the emulation covers
   the locks named here, not every `Mutex` a future change adds to the callback; a new lock on the
   callback needs its own pre-lock and, where a test can reach it, the same emulation. Allocations
   made by C code (an AU or a plug-in's own allocator) are not counted.
