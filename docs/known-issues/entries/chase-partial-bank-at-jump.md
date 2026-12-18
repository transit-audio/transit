<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: Write both bank select bytes (CC 0 and CC 32) before a program change you place exactly at a position you jump to. A later bank-state design will send the missing byte; a test witnesses the limitation and is kept ignored until then.
-->

External MIDI, restoring synth state on Play, Locate and loop wraps (ADR 0071 C2): in a very large session, where transit needs more than one audio block to read the state the synth should have, a program change written exactly at the position you jump to, with only the first half of its bank select written there (CC 0 without CC 32, or CC 32 without CC 0), can go out before the other half of the bank that was in force. The synth then loads that program from the bank it had latched, which may be a different sound. Sessions small enough to be read in one block, and a program written with both bank select bytes, or with none at the jump position, are not affected. To avoid it, write both CC 0 and CC 32 right before such a program change.
