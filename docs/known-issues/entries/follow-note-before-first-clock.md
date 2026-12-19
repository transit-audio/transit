<!-- transit-index
status: Open (#733), documented limitation (0.8.0)
follow-up: Carry the arrival of the device's Start message itself to the recording, so a note between the Start and its first clock pulse counts as played after the start.
-->

Recording from a stop while following a MIDI clock (Follow: Transport and Clock, Record pressed while transit waits for the device's Start): a note is in the take when it arrives at or after the device's first clock pulse after its Start. A note that arrives between the Start message and that first pulse counts as played before the start and is left out of the take. Devices usually send the first pulse right after the Start, often in the same USB packet, so the gap is short, but a note played exactly on the device's Start can fall in it. A note played on or after the first beat's pulse is kept.
