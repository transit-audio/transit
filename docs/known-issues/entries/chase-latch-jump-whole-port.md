<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: A later change to the controller chase will hold up only the channels that have controller history when a punch-in moves a track's events; a test witnesses the limitation and is kept ignored until then.
-->

External MIDI, restoring synth state on Play, Locate and loop wraps (ADR 0071 C2): after a tempo change during playback, punching in on a MIDI track can make transit read again the state of every channel of that track's MIDI port. When another channel of the same port holds a lot of controller history (enough that reading it takes more than one audio block), the first note at the punch-in on that track can be skipped, and the status line says that some notes at the start were not sent because transit was still reading the synth's state from this large session. Later notes play normally. Ports with little controller history, and punch-ins without a tempo change during that playback, are not affected. To avoid it, stop and start playback again after a tempo change before punching in.
