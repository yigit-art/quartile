// Runs the test scripts of the repository in WebAssembly:
//   cargo build --release --lib --target wasm32-unknown-unknown && node web/test.mjs
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { examples } from "./examples.js";
import { lessons } from "./lessons.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const wasm = join(root, "target/wasm32-unknown-unknown/release/quartile.wasm");

// Give worker.js the parts of a browser it uses.
let answer;
globalThis.fetch = async (address) => {
  if (address === "https://example.org/cities.csv") return { ok: true, arrayBuffer: async () => new TextEncoder().encode("city\nLima\n") };
  if (address !== "quartile.wasm") throw new TypeError("refused");
  return { arrayBuffer: async () => readFileSync(wasm) };
};
WebAssembly.compileStreaming = undefined;
globalThis.postMessage = (message) => answer(message);
(0, eval)(readFileSync(join(root, "web/worker.js"), "utf8"));
const run = (job) => new Promise((resolve) => {
  answer = resolve;
  globalThis.onmessage({ data: { files: [], tests: false, trace: false, ...job } });
});

let failed = 0;
const same = (what, got, want) => {
  if (got !== want) {
    failed++;
    console.log(`${what}:\n${got}\n--- expected ---\n${want}`);
  }
};

const data = readdirSync(join(root, "tests/data"), { recursive: true, withFileTypes: true })
  .filter((f) => f.isFile())
  .map((f) => join(f.parentPath, f.name))
  .map((f) => [`../data/${relative(join(root, "tests/data"), f).replaceAll("\\", "/")}`, readFileSync(f)]);
data.push(["../../examples/orders.csv", readFileSync(join(root, "examples/orders.csv"))]);
for (const dir of ["programs", "errors"]) {
  const lib = readdirSync(join(root, "tests", dir, "lib")).map((f) => [`lib/${f}`, readFileSync(join(root, "tests", dir, "lib", f))]);
  for (const file of readdirSync(join(root, "tests", dir)).filter((f) => f.endsWith(".qtl"))) {
    const path = `tests/${dir}/${file}`;
    const script = readFileSync(join(root, path), "utf8");
    // The page cannot open databases.
    if (/\.sqlite"|"postgres/.test(script)) continue;
    const { output } = await run({ script, files: [...data, ...lib], tests: file === "tests.qtl" });
    const want = readFileSync(join(root, path.replace(".qtl", ".out")), "utf8").replaceAll(path, "main.qtl").replaceAll(`tests/${dir}/`, "");
    same(path, output.replaceAll("\\", "/"), want);
  }
}

for (const file of readdirSync(join(root, "tests/inspect")).filter((f) => f.endsWith(".csv"))) {
  const path = `tests/inspect/${file}`;
  const { output } = await run({ inspect: path, files: [[path, readFileSync(join(root, path))]] });
  same(path, output, readFileSync(join(root, path.replace(".csv", ".out")), "utf8"));
}

const { output: cities } = await run({ script: 'load "https://example.org/cities.csv" |> show' });
same("a file from a web address", cities.includes("Lima"), true);
const { output: refused } = await run({ script: 'load "https://example.org/other.csv" |> show' });
const { output: database } = await run({ script: 'load "a.sqlite" table "a" |> show' });
same("a database", database.includes("need the installed version"), true);
same("a file that the page cannot read", refused.includes("this page cannot read it"), true);

const shown = [];
for (const { name, script, files } of examples) shown.push([name, (await run({ script, files: Object.entries(files) })).output]);
same("the examples that stop with an error", shown.filter(([, o]) => o.includes("error:")).map(([n]) => n).join(), "Catch a missing value,Loops and functions");

for (const { title, script, answer, files } of lessons) {
  const [first, last] = [await run({ script, files: Object.entries(files) }), await run({ script: answer, files: Object.entries(files) })];
  same(`the answer to “${title}”`, last.ok ? "works" : last.output, "works");
  same(`“${title}” is not done from the start`, first.output !== last.output, true);
}

const deep = "fn f(x: int) -> int { if x == 0 { 0 } else { 1 + f(x - 1) } }\n";
same("deep calls", (await run({ script: `${deep}print(f(990))` })).output, "990\n");
const { output } = await run({ script: `${deep}print(f(100000))` });
same("too deep calls", output.startsWith("error: "), true);
const save = await run({ script: 'table { a = [1] } |> save "x.csv"' });
same("saved files", JSON.stringify(save.saved), '[["x.csv","a\\n1\\n"]]');

console.log(failed ? `${failed} failed` : "the web version agrees with the compiled one");
process.exit(failed ? 1 : 0);
