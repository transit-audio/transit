<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: Read pan, send, plug-in parameter and master fader automation at the compensated position, and hand each plug-in the transport position of the audio it receives (#872, #866, #614). No workaround is known.
-->

Delay compensation time-aligns the audio. Volume, trim and Mute automation, the metronome click, sidechain keys, notes into note-reading plug-ins, the heard playhead, MIDI clock send and offline bounces follow the compensated audio. Four things still use the position of the block being rendered instead of the position of the audio they act on, so behind a latent plug-in they act early by that plug-in's latency (#872):

- The transport a plug-in is handed (tempo and beat position) is the block's, not that of the audio it receives, so a tempo-synced plug-in after a latent plug-in, such as a ducker, gate or LFO effect, acts early (#866).
- Pan and send level, mute and pan automation play early on a track with latency or behind a latent bus (#614).
- Plug-in parameter automation, including a rack's macros, plays early on an insert after a latent plug-in (#614).
- Master fader automation plays early by the latency that reaches Main (#614).

A bounce matches playback, so both are early by the same amount. Separately, toggling bypass on a latent plug-in shifts that track.
