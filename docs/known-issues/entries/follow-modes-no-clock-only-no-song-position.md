<!-- transit-index
status: Open (#733), by design for 0.8.0
follow-up: A Clock-only follow mode and following the device's Song Position (Song mode) are planned after 0.8.0.
-->

A MIDI input can follow as **Transport** (Start, Stop, Continue and Song Position; transit keeps its own tempo) or as **Transport and Clock** (the device's Start, Stop and Continue, and the tempo of its clock). There is no mode that follows the clock's tempo alone, without the device's Start and Stop. Under Transport and Clock, transit follows in pattern style: the device's Start plays from the cycle start or bar 1, Continue resumes where transit stopped, and a Song Position from the device neither moves transit nor stops it, so a device that sends its song position (a sequencer in song mode) does not place transit at that position.
