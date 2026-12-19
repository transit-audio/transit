<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: Place the return of a hardware insert on the master strip by the delay that reaches Main, as the returns of hardware inserts on other strips are placed (ADR 0073 rule 2.3); a test witnesses the limitation and is kept ignored until then. No workaround is known.
-->

Recording a hardware insert's return with plug-in latency (ADR 0073 rule 2.3): when the hardware insert sits on the master strip and you record its return on an audio track, the take lands late by the plug-in delay the music has when it reaches Main (for example 20 ms with a 20 ms plug-in on any track). Returns of hardware inserts on other strips are placed where they belong, and nothing else you record is affected.
