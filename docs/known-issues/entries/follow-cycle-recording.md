<!-- transit-index
status: Open (#733), documented limitation (0.8.0)
follow-up: Cut the laps of a pass recorded while following on the followed cycle. Until then, switch Cycle off to record while following, or switch EXT off to record in a cycle.
-->

Cycle recording while following a MIDI clock (Follow: Transport and Clock, EXT on, Cycle on): Record is not refused, and the recording starts as any recording while following does (from a stop it waits for the device's Start), but the takes are not cut lap by lap on the followed cycle. While following, how far a pass has run is the followed playhead, which goes back to the cycle start at every wrap, so transit never counts a finished lap: the MIDI of every lap is placed in one take over the cycle, the notes of all laps on top of each other, and an audio take is cut into laps of the cycle's length at the session's tempo, so with the device at another tempo its laps do not line up with the cycle. Recording without Cycle, and cycle recording with EXT off, are not affected.
