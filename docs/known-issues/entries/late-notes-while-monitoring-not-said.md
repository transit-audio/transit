<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: ADR 0073 Part 1.7: count the notes that reached the instrument late during a take and show one notice at the take's end. Until then, a take that sounded uneven while you played it but plays back in time had notes that reached the instrument late.
-->

Recording MIDI into a software instrument (ADR 0073 Part 1.7): when transit falls behind while you record (a heavy session or a CPU spike), some notes can reach the instrument late, so you hear them late as you play. The recorded notes are still placed where you played them, but transit does not yet tell you that this happened during the take. If a take sounded uneven while you played it and plays back in time, this is why; a lighter session or a larger audio buffer avoids it.
