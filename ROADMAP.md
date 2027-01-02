# Roadmap

Quartile is a compiled language for data analysis that you can trust: it checks a script against its data before the script runs, and it
says so when something does not fit. The long-term goal is a language of its own for data science, next to Python, R and Julia. The way there has
two parts. First, Quartile becomes excellent at what it does now. Only when enough people rely on it does it grow
into [other fields](#later).

The order can change with what people need:
[open an issue](https://github.com/yigit-art/quartile/issues) if something is missing or should come sooner. Small things for a first
contribution are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Versions

| Version | |
|---|---|
| 0.7 | Pivot tables, window calculations, HTML reports, checking a script without its data, suggestions in VS Code, a gallery of examples |
| 0.8 | Files at web addresses, SQLite and PostgreSQL, `quartile diff` to compare two files, a guide for SQL users |
| 0.9 | Jupyter notebooks, the Python package on PyPI, the extension in the VS Code Marketplace, times of day |
| 0.10 | `quartile fix`, which suggests code that cleans a file; a mode that runs a script again whenever it changes |
| 0.11 | Hard tests on random data, a security review, and decisions on the final syntax |
| 0.12 | `expect`, which states what has to be true of the data; joins that stop when they would repeat rows; types written by hand for the columns of a file |
| 0.13 | Units such as km and USD, which the compiler checks; joins with the latest earlier row, such as the rate of that day |
| 0.14 | Filters that skip parts of Parquet files, sorting tables larger than memory, `quartile explain`, which tells where a column comes from |
| 0.15 | Speed: small values take less memory, two or four rows are calculated at once, all cores write Parquet files |
| 0.16 | Speed: one pass over a large file for several results, `--watch` keeps what did not change, faster Parquet files, filters, groups by text and first rows |
| 0.17 | `quantile`, `describe`, `covariance`, paired t-tests and tests against a number, regular expressions |
| 0.18 | Rules about values in another table, joins that say how rows go together, files for the rows that break a rule, `--rules` |
| 0.19 | Files in other encodings, numbers such as `1.234,5` and dates such as `31/12/2026`, time zones, rows for days without one, a clear end when memory runs out |
| 0.20 | [Tools for writing scripts](#020-tools-for-writing-scripts) |
| 0.21 | [Speed](#021-speed) |
| 0.22 | [Charts](#022-charts) |
| 0.23 | [Proof](#023-proof) |
| 1.0 candidate | Fixes only |
| 1.0 | Scripts that run with 1.0 keep working in every later 1.x version |

## What comes next

A task is done when what stands behind it is true, the guide describes it, and tests hold it.

### 0.20 Tools for writing scripts

| Task | Done when |
|---|---|
| A code for each error, and a page that explains it | every error in the tests has one |
| The editor shows what a name is, jumps to it and renames it | this also works in a script with 1,000 lines without reading the data again on each key |

### 0.21 Speed

`quartile profile` decides what comes first. These are the places where other tools are known to be faster.

| Task | Done when |
|---|---|
| A table of common work on small, medium and large data, next to DuckDB, Polars and pandas | it is measured again after each change, and also shows where Quartile is slower |
| Large Parquet files, and sorting on disk | the distance to DuckDB is smaller, or it is written down why it is not |
| Columns with many different texts, patterns in text, and files with decimal commas | the same for Polars |
| `describe`, and `quantile` of one whole column | the same for Polars |
| Saving CSV files | the time is known, next to the others |

Every change gives the same results as before, to the last digit, with any number of cores.

### 0.22 Charts

| Task | Done when |
|---|---|
| Heat maps, also of `correlate` | colors can be told apart by people who are color-blind |
| A line of a linear model in `plot` | it is the one that `regress` finds |
| Charts as PNG | they show the same as the SVG |

### 0.23 Proof

| Task | Done when |
|---|---|
| A description of the whole language: types, missing values, overflow, precision, order of operators, scope | each rule has a test |
| Tests with random scripts and damaged files are part of this repository | they run for each change |
| Benchmarks with small, medium and large tables, and files larger than memory, also against R's data.table | they measure start, compiling, running and memory, and show where Quartile is slower |
| A warning when a change makes Quartile slower | it finds a step that was made 30% slower on purpose |
| A guide for Polars users, and one on how the compiler works | each example in them runs in the tests |

Smaller things that are open to everyone, such as `mode`, `sample`, `append`, `clamp` and files with `;`, are in the
[issues](https://github.com/yigit-art/quartile/issues) and can come with any version.

## When it is 1.0

Not on a date, but when all of this is true:

- there is no known bug that gives a wrong result, and none that is a security risk
- a few people use Quartile for real work, and their reports are dealt with
- the documentation covers the whole language, and says what has to fit into memory
- the syntax is settled
- Linux, Windows and macOS pass the same tests

[What the language decides](docs/decisions.md) has the details that are easy to get wrong.

Until then, a new version can change the language. The release notes say what changed and how to adapt a script.

## Later

These are ideas, not promises. None of them starts before people use Quartile regularly, ask for it, and there are enough hands to take care of it:

- **Scientific computing:** arrays, matrices, linear algebra and more statistics
- **A larger language:** types and functions for libraries, a standard library, packages
- **Machine learning:** models that check their input as Quartile checks files
- **Beyond:** graphics processors, neural networks, maps, many computers at once
