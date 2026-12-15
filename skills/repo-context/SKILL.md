---
name: repo-context
description: >
  Use when a task needs broad repository context or the codebase is too large
  for whole-file reads. Builds the smallest useful context with graphify,
  ranges and Repomix compression.
---

# Token-frugal repository context

Order of attack:

1. `.agent/STATE.md` and the tree's `AGENTS.md`.
2. Structural lookup: `python -m graphify query "..."` or `rg` for literals.
3. Read the smallest file or line range that answers the question.
4. Use `lsp` for symbols/references and `ast_edit` for structural rewrites.
5. Only for a genuinely broad question, pack a bounded subtree:

```bash
npx -y repomix@latest <subtree> --style markdown --compress \
  --include "src/**,package.json" --ignore "**/*.test.*" \
  --token-budget 20000 --stdout
```

`--token-budget` fails instead of silently flooding the context. Never pack
the entire multi-app workspace; pack one tree or one feature directory. Do not
repeat packed output in your reply.

Use a read-only `scout` for an unfamiliar subsystem while you work on a known
file. Return decisions and evidence, not raw repository dumps.
