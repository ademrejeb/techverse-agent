#!/usr/bin/env node
// Restore the benchmark fixture workspaces to their canonical failing state.
// Run before a comparison: `node scripts/reset-bench-fixtures.mjs`.
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const root = new URL("../evals/fixtures/", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");

const files = {
  "rust-bug/Cargo.toml": `[package]
name = "rust-bug"
version = "0.1.0"
edition = "2021"

[dependencies]

[workspace]
`,
  "rust-bug/.gitignore": "/target\n",
  "rust-bug/src/lib.rs": `pub fn add(left: u32, right: u32) -> u32 {
    left - right
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        assert_eq!(add(2, 3), 5);
    }
}
`,
  "ts-feature/package.json": `{
  "name": "ts-feature",
  "private": true,
  "type": "module",
  "scripts": { "test": "node --test" }
}
`,
  "ts-feature/src/slug.js": `export function slug(input) {
  return input;
}
`,
  "ts-feature/test/slug.test.js": `import test from "node:test";
import assert from "node:assert/strict";
import { slug } from "../src/slug.js";

test("slug lowercases, trims and hyphenates", () => {
  assert.equal(slug("  Hello World  "), "hello-world");
});
`,
  "py-service/app/__init__.py": "",
  "py-service/app/main.py": `def parse_limit(raw: str, default: int = 20) -> int:
    return int(raw)
`,
  "py-service/tests/test_main.py": `import unittest

from app.main import parse_limit


class ParseLimitTests(unittest.TestCase):
    def test_default_on_empty(self):
        self.assertEqual(parse_limit("", 25), 25)

    def test_default_on_invalid(self):
        self.assertEqual(parse_limit("nope", 25), 25)


if __name__ == "__main__":
    unittest.main()
`,
};

for (const [relative, content] of Object.entries(files)) {
  const target = join(root, relative);
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, content, "utf8");
}
console.log(`reset ${Object.keys(files).length} benchmark fixture files`);
