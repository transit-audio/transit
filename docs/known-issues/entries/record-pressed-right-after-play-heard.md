<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: Place the part played before Play from the transport history's stopped stretch as well (ADR 0073 rule 3.13). Until then, wait a moment after Play before you press Record on a track that records as heard, or start recording from a stop.
-->

Punching in on the fly with plug-in latency (ADR 0073 rule 3.13): when you press Record on a track that records as heard sooner after Play than the session's plug-in delay (for example within 50 ms of Play with 50 ms of delay), what you played between the press and the moment recording started is not placed with the take. If transit then quits unexpectedly during that take, the recovered take is placed from where recording started, not from the press, and it says that its timing was estimated and to check the start. Pressing Record later, or recording from a stop, is not affected, and neither are tracks that record as monitored.
