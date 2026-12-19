<!-- transit-index
status: Open (#733), by design for 0.8.0
follow-up: Sending sync while following an external clock is planned after 0.8.0. Until then, a device that needs transit's clock gets it with EXT off.
-->

While transit follows a MIDI clock (Follow: Transport and Clock, EXT on), it sends no sync: every MIDI output set to send Clock or Transport in **Send sync to MIDI devices** gets nothing (no Clock, Start, Stop, Continue or Song Position), its row says "Not sending sync while following an external clock.", and EXT's hover shows the same under **Sync out**. Sending resumes as soon as following ends (EXT off, or Follow set to Transport or Off). Following with Transport alone does not hold sending.
