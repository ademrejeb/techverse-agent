---
name: handoff
description: >
  Produce a compact brief for a new agent session, a teammate, or after a
  context reset. Use when switching machines, resuming after days, or when the
  user asks "what were we doing" / "where are we".
---

# Handoff

Run:

```bash
node .agent/scripts/refresh.mjs --brief
```

Then write the brief with exactly these sections, nothing else:

1. **Goal** — one sentence, from `.agent/STATE.md` mission + current top action.
2. **Since last session** — the newest `.agent/journal/` entry, trimmed to what
   actually changed and what broke.
3. **Live facts** — paste the refresh output (git heads, dirty trees, graph age,
   health). Do not paraphrase numbers.
4. **Blockers** — from STATE.md risks, only those that stop the next step.
5. **Next action** — one concrete command or file edit. Not a plan.

Rules:

- Facts come from the script, not memory.
- If the journal and STATE.md disagree, the journal wins on *what happened*,
  STATE.md wins on *what it means*; fix the stale one before handing off.
- Never hand off an unexplained red health probe — say which service is down and
  whether it was down before this session.
