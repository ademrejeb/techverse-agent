---
name: graphify
description: >
  Query a codebase as a knowledge graph instead of grepping blindly. Use for
  architecture questions, callers/impact, cross-service and doc-to-code links,
  onboarding, or whenever a tree has graphify-out/graph.json. Builds a local
  deterministic AST graph (tree-sitter); no embeddings, no vector store.
---

# Graphify (workspace flavour)

Installed locally: `graphify 0.9.97` via `python -m graphify` (the console
script is usually not on PATH on Windows). Upstream:
<https://docs.graphify.com>. This workspace has graphs at:

| tree | graph | status |
| --- | --- | --- |
| `aydoesmr/` | `graphify-out/graph.json` | exists, stale (check mtime) |
| `ui/` | `graphify-out/` | exists |
| everything else | — | build on first structural question |

## Rules

1. **Before the first grep/glob/read of a structural task**, run
   `python -m graphify query "<the task as a question>"` from the tree root and
   open the files it returns first.
2. **Before changing a symbol**, `python -m graphify explain "<symbol>"` (or
   `path "A" "B"`) to list neighbors. If callers live outside the files you plan
   to edit, say so in your plan.
3. **Literal lookups stay grep**: error strings, env keys, hardcoded IDs. Text
   matches never prove callers.
4. **Cite the graph result** (symbol + path) in the answer. If the graph is
   missing or stale, say so and fall back to source reads — do not invent
   evidence.
5. The graph reflects committed code. Read your own edits from disk.

## Commands

```bash
# from the tree root
python -m graphify update .              # code-only refresh, no LLM, fast
python -m graphify query "where is X created"
python -m graphify explain "FactoryService"
python -m graphify path "route.ts" "policy.engine.ts"
python -m graphify diagnose multigraph   # only when edge collapsing is suspected

# cross-tree questions: merge the two graphs, then query the merged file
python -m graphify merge-graphs aydoesmr/graphify-out/graph.json ui/graphify-out/graph.json
```

`update .` needs no key. Full builds (`graphify .`) add docs/PDFs and need an
LLM backend for community labels — skip it unless the question is about docs.

## Keep it fresh

After a batch of commits, or when the generated block in `.agent/STATE.md`
reports a graph older than the last commit:

```bash
python -m graphify update .
```

Do not commit `graphify-out/` unless the tree already tracks it. Root
`.graphifyignore` keeps vendored/build output out of a combined graph.
