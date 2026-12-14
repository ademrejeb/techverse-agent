import test from "node:test";
import assert from "node:assert/strict";
import { slug } from "../src/slug.js";

test("slug lowercases, trims and hyphenates", () => {
  assert.equal(slug("  Hello World  "), "hello-world");
});
