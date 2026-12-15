---
name: github-workflow
description: >
  Use for GitHub issues, pull requests, actions and code search when the
  repository has a GitHub remote. Prefers the concise open-source `gh` CLI over
  loading a large GitHub MCP tool schema.
---

# GitHub workflow

Use `gh` for GitHub-specific work; use `git` for local history and diffs.

```bash
gh auth status
gh pr view --json number,title,state,mergeable,statusCheckRollup,url
gh issue view <number> --comments
gh run list --limit 10
gh run view <id> --log-failed
gh api repos/{owner}/{repo}/pulls/<n>/comments --paginate
```

Rules:

- Read before writing: `gh pr view`, `gh issue view`, `gh run view`.
- Never force-push, merge, close or delete without explicit user approval.
- Use `--json` and `jq` to return only the fields needed; do not dump full
  API responses.
- If `gh` is not authenticated, fall back to `git`/the GitHub web page and tell
  the user which command they need to run (`gh auth login`).
- Do not add the official GitHub MCP server just for a one-off lookup; its
  tool schema is large. Add it only if issue/PR automation becomes a repeated,
  high-volume need.
