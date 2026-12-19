<!-- transit-index
status: Open (#733), documented limitation (0.8.0)
follow-up: Show the heard position while following, mapping the presented output frame through the followed blocks.
-->

While transit follows a MIDI clock (Follow: Transport and Clock, playing), the playhead, the position readouts and every command at the playhead use the followed position transit is rendering, not the position you hear: they are ahead of what you hear by the output latency (the **Output latency** line in **Audio > Audio Devices > System**: the interface's output delay plus the plug-in delay compensation). With EXT off the playhead shows the heard position as usual ([The playhead and output latency](../../user-guide.md#the-playhead-and-output-latency)). Recording while following is not affected: takes are placed at their followed positions.
