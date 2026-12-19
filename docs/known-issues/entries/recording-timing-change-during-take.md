<!-- transit-index
status: Open, documented limitation (0.8.0)
follow-up: ADR 0073 rule 3.6: mark such a take as approximate and say once per take how far off it may be. Until then, settle plug-ins and Delay Compensation before you record, and check the timing of a take during which something changed.
-->

Recording with plug-in latency (ADR 0073 rule 3.6): a take recorded with monitoring off, direct monitoring or an acoustic instrument (placed as heard), or from a hardware return, is moved back by the plug-in delay that was in force when recording started. If that delay changes during the take (a plug-in reports a new latency, a latent plug-in is added, removed or bypassed, or Delay Compensation is switched), the part recorded after the change sits off by the difference, and transit does not yet tell you. With Delay Compensation off, tracks are not lined up, so such a take's placement is only approximate; transit does not say that yet either. Takes recorded while you monitor through transit are not affected. To avoid it, leave plug-ins and Delay Compensation alone while recording, and check a take's timing if something changed while it was recorded.
