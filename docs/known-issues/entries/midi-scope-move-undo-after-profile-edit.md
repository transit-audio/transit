<!-- transit-index
status: Open, by design (ADR 0028 decision 19)
follow-up: Undo the move before editing the controller profile again; the behavior is accepted, not scheduled.
-->

Undoing or redoing a MIDI mapping's move between Session and Controller scope after the controller profile changed in between can replace or drop that profile change (#142, [ADR 0028](../../adr/0028-midi-learn-mappings.md) amendment 2026-12-08). The move is one undo step that restores both stores, and it restores whole mappings. After a Controller-to-Session move, a new Controller mapping on the same source or target is replaced when the move is undone, and does not come back on redo. After a Session-to-Controller move, an edit of the moved row (its range, for example) is lost when the move is undone, and redo brings the mapping back as it was moved, not as edited. Other Controller-scope changes still make no undo step.
