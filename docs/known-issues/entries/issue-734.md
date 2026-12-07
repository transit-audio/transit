<!-- transit-index
status: Open (#734), retirement audit narrowed
follow-up: Review the retained candidates against their handlers and API contracts before deciding which to surface or retire.
-->

The command reachability gate has 239 undecided exceptions and 19 decided control-only exceptions after the consumption audit retired 119 of the 146 stub/duplicate candidates. Of the 27 retained candidates, five are metadata queries now classified as control-only; the rest have distinct working behavior or need a user-facing API ruling (file.send_to_sibelius). Saved fields remain readable, and clip.loop retains shared loop identifiers. The original orphan and control-only commands are unchanged; the gate is not ready to require an empty undecided section.
