<!-- transit-index
status: Open, stated limit (ADR 0018 E.3)
follow-up: Poll again within the frame's render budget once an offline service has answered, if a plug-in is seen to do this; the render still completes, only slower.
-->

A hosted plug-in that asks for main-thread work (a restart, a callback or a rescan) on every block makes a render started from the studio's own menus, headers and dialogs (Export Audio, stems by output path, DAWproject export, Freeze, Flatten, Bounce in Place) render one block per frame while it does: the render pauses for the plug-in host to service the request, and a stepped render returns for the frame instead of waiting for that service (ADR 0018 E.2, E.3). At 60 frames per second and 1024-frame blocks at 48 kHz that is about 1.3 times real time, so a five-minute freeze takes about four minutes. The window stays responsive and Cancel works throughout. Renders that block on their own thread (consolidated stems, `transit-cli`, scripts, and the commands the studio runs for its control protocol and assistant) are not slowed this way.
