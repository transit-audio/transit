<!-- transit-index
status: Open (#733), by design
follow-up: None planned; the device starts as soon as a cycle or locate puts a bar line in reach. A compact transport-bar indication for a waiting device is an idea for the sync Mode menu installment.
-->

A pattern device (Send sync to MIDI devices, Transport on with Song Position on locate off) started inside a cycle that holds no bar line, such as bar 1 beats 2 to 4, stays stopped for as long as transit loops there: transit starts a pattern device only on a bar line, so its pattern's step 1 never falls off one ([ADR 0043](../../adr/0043-hardware-sync-transport-and-clock.md), amendment 2026-12-09 (2), item 4). With Clock on it gets transit's running clock meanwhile, and its row in **Audio > Audio Devices > MIDI** says "Waiting for the next bar line". Widen the cycle over a bar line, or turn the cycle off, and the device starts at the next bar line playback reaches.
