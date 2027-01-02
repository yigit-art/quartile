// Checks the extension without VS Code: `node editors/vscode/test.js`.
const assert = require("node:assert");
const { readdirSync, readFileSync } = require("node:fs");
const path = require("node:path");
const { suggestions } = require("./complete.js");
const { nameAt, renamed, isSafe } = require("./names.js");
const { parseError } = require("./errors.js");

const root = path.join(__dirname, "../..");
const read = (...file) => readFileSync(path.join(root, ...file), "utf8").replace(/\r\n/g, "\n");

// Every error that the language can give is put in the right place.
let count = 0;
for (const file of readdirSync(path.join(root, "tests/errors")).filter((f) => f.endsWith(".out"))) {
  const output = read("tests/errors", file);
  const lines = read("tests/errors", file.replace(".out", ".qtl")).split("\n");
  const script = `tests/errors/${file.replace(".out", ".qtl")}`;
  const found = parseError(output, script);
  assert(found && found.message && found.line < lines.length, file);
  if (output.includes(`--> ${script}:`)) {
    const shown = output.split("\n").find((l) => /^\d+ \| /.test(l)).replace(/^\d+ \| /, "");
    assert.equal(lines[found.line], shown, file);
    assert(found.length >= 1 && found.column + found.length <= [...shown].length + 1, file);
  }
  count++;
}
assert(count > 20);
const other = "error: no\n --> /a/lib.qtl:3:2\n  |\n3 | x\n  | ^\n";
assert.equal(parseError(other, "/a/main.qtl").message, "no\n(in /a/lib.qtl, line 3)");
assert.equal(parseError(other, "/a/lib.qtl").line, 2);
const named = parseError("error[zero-division]: division by zero on line 7\n", "/a/main.qtl");
assert.deepEqual([named.kind, named.message, named.line], ["zero-division", "division by zero on line 7", 6]);
assert.equal(parseError("main.qtl is fine\n"), null);

// Suggestions replace the word that is being written.
const item = (name, insert) => ({ name, kind: "column", insert, detail: "int", about: "" });
const offer = (replace, ...items) => JSON.stringify({ replace, items });
let got = suggestions(offer(2, item("age", "age"), item("max", "max(")), "|> where ag", "");
assert.deepEqual([got.start, got.end], [9, 11]);
assert.deepEqual(got.items.map((i) => [i.filter, i.call]), [["age", false], ["max", true]]);
got = suggestions(offer(5, item("unit price", "`unit price`")), "|> where `unit", "` > 3");
assert.deepEqual([got.start, got.end, got.items[0].filter], [9, 15, "`unit price"]);
got = suggestions(offer(2, item('"Oslo"', '"Oslo"')), '|> where a == "😀', '"');
assert.deepEqual([got.start, got.end, got.items[0].filter], [14, 18, '"Oslo"']);

// Renaming changes all places of a name, and only those.
const script = "let a = 1\nlet b = 2 # a\nprint((a), b)\n";
const names = JSON.stringify([
  { name: "a", kind: "variable", file: "", places: [[4, 5], [31, 32]] },
  { name: "b", kind: "variable", file: "", places: [[14, 15], [35, 36]] },
]);
const a = nameAt(names, 32);
assert.equal(renamed(script, a, "long"), "let long = 1\nlet b = 2 # a\nprint((long), b)\n");
assert.equal(nameAt(names, 24), undefined);
assert(isSafe(names, names.replace('"a"', '"c"'), a, "c"));
assert(!isSafe(names, names.replace('"a"', '"b"').replace(",[31,32]", "").replace("[35", "[31,32],[35"), a, "b"));

// The steps are colored, all of them.
const steps = /const STEPS[^=]*= &\[([^\]]*)\]/.exec(read("src/parser.rs"))[1].match(/\w+/g);
const grammar = read("editors/vscode/quartile.tmLanguage.json");
for (const step of steps) assert(new RegExp(`[(|]${step}[|)]`).test(grammar), `${step} is not in the grammar`);
JSON.parse(grammar);
JSON.parse(read("editors/vscode/language-configuration.json"));

// The version is that of the language.
const version = /^version = "(.*)"/m.exec(read("Cargo.toml"))[1];
assert.equal(require("./package.json").version, version, "the version differs from Cargo.toml");
console.log(`the extension understands all ${count} errors`);
