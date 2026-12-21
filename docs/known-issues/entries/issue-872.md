<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: Read pan, send, plug-in parameter and master fader automation at the compensated position, and hand each plug-in the transport position of the audio it receives (#872, #866, #614). No workaround is known.
-->

Delay compensation time-aligns the audio, and Volume, trim and Mute automation, the metronome click, sidechain keys, notes into note-reading plug-ins, the heard playhead, MIDI clock send and offline bounces follow it. Behind a latent plug-in, four things still use the position of the block being rendered instead of the position of the audio they act on, so they act early by that plug-in's latency (#872): the transport a plug-in is handed, so a tempo-synced plug-in after a latent plug-in, such as a ducker, gate or LFO effect, acts early (#866); pan and send level, mute and pan automation; plug-in parameter automation, including a rack's macros; and master fader automation (#614). A bounce matches playback, so both are early by the same amount. Separately, toggling bypass on a latent plug-in shifts that track.
