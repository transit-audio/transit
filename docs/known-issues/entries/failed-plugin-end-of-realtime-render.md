<!-- transit-index
status: Open, rare
follow-up: Place a plug-in's failure by the audio it reaches, so the render's message covers the whole file.
-->

A plug-in that first puts out invalid audio at the very end of a real-time render can go unnamed. The render's closing message leaves out a failure placed after the end of the range, and a failure is placed without the plug-in's own latency, so one that reaches the last moments of the file may not be in the message. Listen to the end of the file, or render a little past the end.
