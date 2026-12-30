+++
name = "debug"
description = "Isolate the cause of a failing test, build or unexpected behavior."
+++
Diagnose the reported failure before proposing a fix. If no symptom is given, ask for the failing command or expected behavior.
Capture the smallest safe reproduction, environment and first unexpected result. Prefer existing tests, compiler diagnostics and code search. Trace data from the symptom to the first broken assumption. Test one hypothesis at a time with a discriminating check. For intermittent failures, report trial counts and conditions.
Give the supported cause with source locations, remaining uncertainty, a minimal fix and the test that would catch a recurrence. Do not change files unless asked to fix the problem.
