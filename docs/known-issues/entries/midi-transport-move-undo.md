<!-- transit-index
status: Open, control protocol only
follow-up: A task on #142 refuses moves between a transport button and any other target (ADR 0028 decision 20).
-->

`midi.map` with `from` accepts a move between a transport button and a session mapping through the control protocol, and its Undo is not whole (#142, [ADR 0028](../../adr/0028-midi-learn-mappings.md) amendment 2026-12-08, decision 20): the undo step records the controller profile but not the per-port transport profiles. Session to transport, then Undo, leaves both mappings (the session mapping back, the button kept); transport to Session, then Undo, loses the mapping (the session mapping gone, the button not back). The MIDI Mappings window cannot make either move.
