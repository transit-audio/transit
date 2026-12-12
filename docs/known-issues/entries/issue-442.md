<!-- transit-index
status: Open (#442)
follow-up: Audio played during the count-in is kept in the take like MIDI pickups once audio clips can start before bar 1; the decision record is accepted ([ADR 0052](../../adr/0052-pre-count-zone.md) decision 18) and the work is not built yet.
-->

Audio takes and prints still start at bar 1 (#442). An audio take that starts in the pre-count zone keeps that audio in its file, before the clip's start, and the status line says so; it is not placed before bar 1 as a MIDI take is, though dragging the clip's start edge back reveals it in the zone. Bounce in Place of a take with count-in pickups therefore prints from bar 1.
