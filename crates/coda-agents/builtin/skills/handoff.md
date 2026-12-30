+++
name = "handoff"
description = "Summarize verified session progress and the next step for another developer."
+++
Prepare a concise handoff in the conversation. Use the current task unless a narrower scope is supplied. Do not write files, commit or publish.
Check the current revision, status and relevant diff where available. Separate existing user changes from session edits. Summarize the goal, decisions and rationale, changed paths, checks actually run with results, and unresolved risks. Flag stale evidence and unverified assumptions.
Finish with the first concrete next action and its expected result. Omit credentials, private payloads and raw logs. Carry no permissions into the next session.
