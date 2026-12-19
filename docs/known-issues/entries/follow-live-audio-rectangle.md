<!-- transit-index
status: Open (#733), display only
follow-up: Draw a live audio take while following at the length it will be placed with.
-->

Recording audio while following a MIDI clock at a tempo other than the session's (Follow: Transport and Clock): the take's rectangle drawn while recording grows with the followed playhead, but the audio take is placed unstretched at its real length. So when you stop, the audio clip is shorter than the rectangle that was drawn (device faster than the session) or longer (device slower), and the live waveform inside the rectangle does not fill it. The recorded audio and its placement are not affected; MIDI takes are drawn and placed at the followed positions.
