---
name: library-docs
description: >
  Use for library, framework or API questions where version-specific details
  matter. Fetches current docs through the Context7 MCP server instead of
  relying on model memory.
---

# Library docs (Context7)

Use this whenever the task depends on how a library, SDK, framework or cloud
API actually works today, especially when a version, migration or unfamiliar
method is involved.

## Workflow

1. Resolve the library once:
   `mcp__context7_resolve-library-id` with `libraryName` and the actual
   `query`.
2. Fetch only the relevant docs:
   `mcp__context7_query-docs` with the returned `libraryId`, the same query,
   and the language being written.
3. Use at most one resolve plus one query unless the API surface is genuinely
   split. Prefer an exact library ID from the user (`/vercel/next.js`) over
   another search.
4. Apply the result to this repo's versions and conventions. Cite the library
   ID in one line; do not paste large doc dumps into the answer.
5. If Context7 is unavailable or rate-limited, use the official documentation
   URL with `read`; say that you switched.

This is provider-neutral: any model can call the same MCP tool. Do not install
the library's docs as a second source of truth.
