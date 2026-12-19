<!-- transit-index
status: Open (#733), documented limitation (0.8.0)
follow-up: Stage the press lead through the followed positions instead of the session's tempo.
-->

Punching in on the fly while following a MIDI clock at a tempo other than the session's (Follow: Transport and Clock, Record pressed while playing): the notes you played between pressing Record and the moment recording started (the press lead) end exactly where the take starts, but that stretch is laid out at the session's tempo, so its length is off by the tempo ratio: with the device at 150 BPM in a 120 BPM session, 100 ms of lead is placed 25 ms long. A note played in that moment can therefore land slightly early or late. Punching in at the session's tempo, and recording from a stop, are not affected.
