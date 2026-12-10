<!-- transit-index
status: Open (#786), by design
follow-up: None planned; a plug-in that reports its changes (as most do for the controls in their own windows) is not affected.
-->

A hosted plug-in whose saved state differs slightly on every read: a change made only in its own window that it does not report, and that touches only those same bytes, will not make closing ask to save (#786). transit learns which bytes of such a plug-in's state vary from two reads taken one right after the other, and a difference only in those bytes does not count as a change. The changed bytes are still stored, so a Save keeps them; parameter changes, the plug-in's own "state changed" notice, and any change to other bytes or to the state's length still ask.
