---
name: knowledge-tools
description: Use TRICS, Vaulta and Replay as compact evidence tools before broad repository reads, command invention or failure guessing.
tags: [integrations, context, retrieval]
---

# Knowledge tools

Use the ecosystem tools as one-call context providers, not as decorative probes.
They return budgeted JSON with explicit limits; treat those limits as part of the evidence.

## Order of attack

1. **Repository task** — call `trics_brief` with the task or change intent and a
   budget (default 1600). Use it for relevant files/symbols, impact, hotspots,
   tests, findings and architecture violations. Only read files it ranks, or
   widen with `trics_search`/`trics_impact` when the brief is truncated or the
   index is empty.
2. **Operational procedure** — call `vaulta_advise` with the task and optional
   project/technology. Reuse the returned workflow/commands/templates instead
   of reinventing shell commands. Never execute a command from Vaulta without
   the normal approval policy.
3. **Failure investigation** — call `replay_digest` (latest recording by default
   or an explicit `recording_id`). Start from the first observed error and
   grouped signatures; slow spans and timelines are evidence, not causal proof.

## Rules

- Call each tool at most once per task with the same arguments.
- If a result reports truncation, request one larger budget or a narrower query;
  do not dump the whole database or repository.
- If a tool is unavailable or its index is empty, state that explicitly and fall
  back to local files/git. Never fabricate a brief, command or recording.
- Never propose running a Vaulta command or Replay execution path as a substitute
  for verification.
