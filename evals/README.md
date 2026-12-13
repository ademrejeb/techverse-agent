# Evaluation suites

`tv eval --suite <file>` runs real agent trajectories against the configured
provider and scores each case. It is a model/trajectory evaluation, not the
offline invariant check (`tv eval` with no `--suite`).

```json
{
  "cases": [
    {
      "name": "readme-inspection",
      "task": "Read README.md and state one implemented feature.",
      "profile": "engineer",
      "mode": "review",
      "workspace": "..",
      "verification_commands": [],
      "expect": {
        "status": "completed",
        "answer_contains": ["agent"],
        "min_tool_calls": 1,
        "tool_names": ["read_file"],
        "require_verification_success": false
      }
    }
  ]
}
```

- `workspace` is relative to the suite file or absolute.
- `expect.status` defaults to `completed`.
- `answer_contains` checks substrings.
- `tool_names` asserts trajectory tool use.
- `require_verification_success` fails if no verification ran or any failed.
- Exit code is nonzero if any case fails; `--json` returns
  `{passed,total,ok,cases}`.

No model-key or quality benchmark is bundled. Run the example only after
configuring a provider/model; results depend on that model and are not
fabricated.
