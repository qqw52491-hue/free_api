import test from "node:test";
import assert from "node:assert/strict";
import { displayPath, localFileLink } from "../src/utils/localPath.ts";

test("paths support drive letters, UNC, file URIs and encoded characters", () => {
  assert.equal(displayPath("C:\\工作 目录\\图.png"), "C:/工作 目录/图.png");
  assert.equal(localFileLink("file:///C:/a%20b/%23%25.md#L9"), "C:/a b/#%.md");
  assert.equal(displayPath("file://server/share/a%20b.txt"), "//server/share/a b.txt");
  assert.equal(localFileLink("file://localhost/Users/a%20b/图.png"), "/Users/a b/图.png");
  assert.equal(displayPath("/home/user/#1 100%.txt"), "/home/user/#1 100%.txt");
});
