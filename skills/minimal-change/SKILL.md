---
name: minimal-change
description: Make the smallest complete change that solves the task without adding speculative abstractions.
tags: [engineering, refactoring, minimalism]
---

# Minimal change

- Find the existing pattern and reuse it.
- Delete dead code before adding an abstraction.
- Do not add a dependency for a one-line task.
- Do not add fallbacks for states that cannot occur.
- Keep public interfaces stable unless the task requires a migration.
- Verify the actual behavior after the change; stop when the request is complete.
