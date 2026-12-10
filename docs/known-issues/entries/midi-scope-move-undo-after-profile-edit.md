<!-- transit-index
status: Open, decision pending (ADR 0028 decision 19)
follow-up: The maintainer chooses among the options in the ADR 0028 amendment 2026-12-08; until then, undo a Scope move before changing the controller profile again.
-->

Undoing or redoing a MIDI mapping's move between Session and Controller scope after the controller profile changed in between can remove that profile change for good (#142, [ADR 0028](../../adr/0028-midi-learn-mappings.md) amendment 2026-12-08, decision 19). The move is one undo step that replays the profile change it recorded: it removes recorded mappings by target and stores recorded mappings with the replace rule. After a Controller-to-Session move, a new Controller mapping on the same source or target is removed when the move is undone and does not come back on Redo. After a Session-to-Controller move, an edit of the moved row (its range, for example) is lost when the move is undone, and Redo brings the mapping back as it was moved. After a Session-to-Controller move, Undo, and a new Controller mapping on the same source, Redo removes that new mapping. Other Controller-scope changes make no undo step.
