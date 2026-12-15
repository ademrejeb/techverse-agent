---
name: context-sync
description: >
  Keep the workspace brain current. Use at the start of a session, after any
  substantial change, when switching between app trees, or when asked "where
  are we". Refreshes generated facts and updates the progress ledger so the next
  agent does not re-discover the state.
---

# Context sync

Two files carry the workspace state:

- `.agent/STATE.md` — narrative + a generated facts block (between the
  `generated:start` / `generated:end` markers). Agents read this first.
- `.agent/journal/YYYY-MM.md` — append-only reasoning history.

## Start of session

```bash
node .agent/scripts/refresh.mjs --brief
```

Prints: per-tree git head/dirty state, graph age vs last commit, env keys
present (names only), and live health for the suite ports. Then read
`.agent/STATE.md` and the touched tree's own `AGENTS.md`.

## After a substantial change

1. `node .agent/scripts/refresh.mjs` — re-stamps the generated block.
2. Edit the **narrative** in `.agent/STATE.md`:
   - move the app's row forward in *Where we are* (with the proof: command,
     test, or URL);
   - add a *Decision* only if a real tradeoff was chosen;
   - add/remove *Risks* — never silently drop a known one;
   - rewrite *Next actions* so the top item is the actual next thing.
3. Append to this month's journal: what changed, why, what broke, what was
   deliberately skipped.

Rules:

- Never edit inside the generated markers by hand.
- Never claim a status without evidence. "Implemented" means a command or page
  proved it; "partial" means you name the missing half.
- Deleting a stale risk is a claim that it was fixed — say how.
- Keep STATE.md under ~120 lines. Detail belongs in the journal.
