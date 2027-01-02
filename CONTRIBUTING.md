# Contributing to Quartile

Thank you for looking. Small changes are very welcome, and you do not need to know compilers to make one.

## Add a function (one file)

Create `src/functions/reverse.rs`:

```rust
use super::{Code, Function};

pub const FUNCTIONS: &[Function] = &[Function {
    name: "reverse",
    about: "Turns a text around.",
    example: "reverse(\"abc\")",
    gives: "cba",
    code: Code::StrToStr(|s| s.chars().rev().collect()),
}];
```

That is all. The build finds the file, the compiler gets the function, `quartile functions` lists it, and
`cargo test` checks that the example gives the result you wrote. `Code` in `src/functions/mod.rs` has a
variant for each signature; to add a signature, add one line there.

## Add an aggregate (one file)

Copy `src/aggregates/mean.rs`. An aggregator has a state, `add` for one value, `merge` for the states
of two cores, and `finish`. `example` and `gives` are its test, too.

## Add a unit (one line)

Units are in `src/units.list`, one on each line: `nmi = 1852 m ; nautical mile`. Name where the size comes from in the
pull request.

## Things waiting for someone

Functions: `clamp`, `title`, `pad_left`.

Aggregates: `product`, `mode`, `quantile`, `range`, `skewness`.

Other small things:

- a file with `;` between its cells
- a better error message: find one that confused you, and make it say what to do
- a script in `examples/` that answers a real question with open data
- a translation of the README

Larger things, best discussed in an issue first: more kinds of charts,
extensions for other editors, faster CSV reading.

## Working on the code

```sh
cargo run -- run examples/orders.qtl
cargo test
cargo fmt && cargo clippy --all-targets
```

| | |
|---|---|
| `lexer.rs`, `parser.rs`, `ast.rs` | text to syntax tree |
| `check.rs` | names, types, missing values; splits pipelines into kernels |
| `ir.rs` | the typed program that comes out |
| `codegen.rs`, `pairs.rs` | machine code, with [Cranelift](https://cranelift.dev); the same for two rows at once |
| `sieve.rs` | simple filters for 16 to 64 rows at once, before the machine code |
| `interpret.rs` | runs the same program without machine code, for the web page |
| `engine.rs`, `few.rs` | runs kernels on all cores; sort, group and join; grouping into few groups |
| `large.rs`, `ahead.rs` | runs the first steps on files that do not fit into memory, and lets later pipelines read along |
| `kept.rs` | what `--watch` keeps from one run to the next |
| `skip.rs` | finds the parts of a file that a filter rules out |
| `disk.rs` | sorts tables that do not fit into memory |
| `explain.rs` | tells where a column comes from |
| `chart.rs` | `bars`, `histogram` and `plot` |
| `window.rs`, `pivot.rs` | `window`; `pivot` and `unpivot` |
| `stats.rs` | `describe`, `correlate`, `covariance`, `regress` and `compare`; `tests/reference.py` compares them with SciPy |
| `pattern.rs` | regular expressions |
| `complete.rs` | suggestions for editors |
| `jupyter.rs`, `session.rs`, `cell.rs` | notebooks: the messages, what stays between cells, and a cell while it runs; `python tests/jupyter.py` checks them |
| `page.rs`, `schema.rs` | `quartile report`; `quartile schema` and `--schema` |
| `inspect.rs`, `hints.rs` | `quartile inspect`; help for habits from other languages |
| `web.rs`, `database.rs`, `postgres.rs` | files at web addresses; SQLite, and what databases share; PostgreSQL |
| `diff.rs`, `fix.rs`, `watch.rs` | `quartile diff`; `quartile fix`; `--watch` |
| `host.rs` | the terminal and files, or the web page |
| `editors/vscode/` | the VS Code extension; `node editors/vscode/test.js` checks it |
| `docs/demo.py` | draws the animation at the top of the README from what Quartile prints |
| `python/` | the Python package; `python python/test.py` checks it, and `python/wheels.py` packs it for PyPI |
| `files.rs`, `csv.rs`, `pq.rs`, `pages.rs`, `table.rs`, `column.rs`, `text.rs`, `loose.rs` | files (`pages.rs` takes the pages of most Parquet files apart), tables, how columns keep small values in little space, the text table, and texts that are only put into it when a step needs that |

To test a change to the language, add a script to `tests/programs`, or to `tests/errors` if it should
fail, and run `BLESS=1 cargo test --test golden`. That writes the output to a `.out` file; read it
before you commit it. `python bench/compare.py` and
`python bench/compare_windows.py` check results against pandas on random tables, and
`python bench/calculations.py` checks random calculations against Python.

The tests run every script twice, compiled and interpreted, so a change to `codegen.rs` usually needs the same
change in `interpret.rs`. To work on the [playground](https://yigit-art.github.io/quartile/) in `web/`:

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --lib --target wasm32-unknown-unknown && node web/test.mjs
```

Keep a pull request to one thing. By contributing, you agree to license your work under MIT and Apache-2.0.
