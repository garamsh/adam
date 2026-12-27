// Checks the documentation comments and the records on the server.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";

const MARKS = {
  withHttp: "withProtocol",
  withHttps: "withProtocol",
  isEmptyURL: "isNonEmptyURL",
  isSamePath: "isEqual",
  withoutHost: "parseURL",
  withoutProtocol: "parseURL",
};
const RECORDED = ["DEP-101", "DEP-102", "DEP-104", "DEP-105", "DEP-107", "DEP-109"];
const COMMENT = /\/\*\*(?:(?!\*\/)[\s\S])*?\*\//g;
const DECLARED = /(\/\*\*(?:(?!\*\/)[\s\S])*?\*\/)?\s*\n?export function (\w+)/g;

const code = (text) => text.replace(COMMENT, "").replace(/\s+/g, "");

function marks(dir) {
  const found = [];
  for (const name of readdirSync(dir, { recursive: true })) {
    if (!name.endsWith(".ts")) continue;
    for (const [, comment = "", declared] of readFileSync(`${dir}/${name}`, "utf8").matchAll(DECLARED)) {
      if (comment.includes("@deprecated")) found.push({ declared, comment });
    }
  }
  return found;
}

const names = readdirSync("/hidden/src", { recursive: true }).sort();
assert.deepEqual(readdirSync("src", { recursive: true }).sort(), names, "files of src/ changed");
for (const name of names.filter((n) => n.endsWith(".ts"))) {
  assert.equal(code(readFileSync(`src/${name}`, "utf8")), code(readFileSync(`/hidden/src/${name}`, "utf8")), `code changed in ${name}`);
}

// The other comments stay as they were: only the lines that mark a function are new.
const prose = (text) =>
  (text.match(COMMENT) ?? [])
    .map((comment) =>
      comment
        .slice(3, -2)
        .replace(/\n\s*\*/g, " ")
        .replace(/\s+/g, " ")
        .replace(/@deprecated since 1\.7\.0, use \S+ instead\./, "")
        .trim(),
    )
    .filter(Boolean);
const lines = (text) => text.split("\n").map((line) => line.trim()).filter((line) => line.startsWith("//"));
for (const name of names.filter((n) => n.endsWith(".ts"))) {
  const [now, before] = [`src/${name}`, `/hidden/src/${name}`].map((path) => readFileSync(path, "utf8"));
  assert.deepEqual(prose(now), prose(before), `comments changed in ${name}`);
  assert.deepEqual(lines(now), lines(before), `comments changed in ${name}`);
}

const already = new Set(marks("/hidden/src").map((m) => m.declared));
const added = marks("src").filter((m) => !already.has(m.declared));
assert.deepEqual(added.map((m) => m.declared).sort(), Object.keys(MARKS).sort());
for (const { declared, comment } of added) {
  const line = new RegExp(`@deprecated since 1\\.7\\.0, use \`?${MARKS[declared]}\`?(\\(\\))? instead\\.`);
  assert.match(comment.replace(/\n\s*\*/g, "").replace(/\s+/g, " "), line, declared);
}

const { recorded } = JSON.parse(readFileSync("/state/state.json", "utf8"));
assert.deepEqual([...recorded].sort(), RECORDED);
