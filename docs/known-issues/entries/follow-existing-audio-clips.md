<!-- transit-index
status: Open (#857), by design in 0.8.0
follow-up: Give tempo and position one authority while following, so audio clips, the grid and the readouts agree with the followed clock.
-->

Playing a session with audio clips while following a MIDI clock at a tempo other than the session's (Follow: Transport and Clock): each audio clip starts where the followed position reaches its start, then plays at its normal speed. Only its start is on the followed grid. With the device faster than the session a clip runs past its drawn end and is cut off when the next clip on the track starts; with the device slower it ends early and leaves a gap. The Min:Secs readout shows the followed position measured at the session's tempo, not elapsed time. Nothing in the session is changed. Set the session tempo to the device's tempo to play audio clips in time with it. MIDI clips are not affected.
