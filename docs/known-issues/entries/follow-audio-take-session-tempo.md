<!-- transit-index
status: Open (#733), by design in 0.8.0
follow-up: Decide how an audio take recorded at a followed tempo relates to the session's tempo (for example by offering to set the session tempo from the followed clock).
-->

Recording audio while following a MIDI clock at a tempo other than the session's (Follow: Transport and Clock): the audio take is recorded and placed unstretched, in real time, and following does not change the session's tempo. The take starts on the bar where recording started, but after that its beats sit at the device's tempo while the grid, the clip's length in bars and the audio editor's ruler show the session's tempo. With a device at 150 BPM and a session at 120 BPM, five recorded beats fill each drawn bar. Nothing is lost and the audio is not altered. To have an audio take line up with the grid, set the session tempo to the device's tempo before recording. MIDI takes are not affected: notes are stored at the followed positions.
