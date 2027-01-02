# Roadmap

What is planned, in this order. The order can change with what people need:
[open an issue](https://github.com/yigit-art/quartile/issues) if something is missing or should come sooner. Small things for a first
contribution are in [CONTRIBUTING.md](CONTRIBUTING.md).

| Version | |
|---|---|
| 0.7 | Pivot tables, window calculations, HTML reports, checking a script without its data, suggestions in VS Code, a gallery of examples |
| 0.8 | Files at web addresses, SQLite and PostgreSQL, `quartile diff` to compare two files, a guide for SQL users |
| 0.9 | Jupyter notebooks, the Python package on PyPI, the extension in the VS Code Marketplace, times of day |
| 0.10 | `quartile fix`, which suggests code that cleans a file; a mode that runs a script again whenever it changes; what users ask for most |
| 0.11 | Hard tests on random data, a security review, and decisions on the final syntax |
| 0.12 | `expect`, which states what has to be true of the data; joins that stop when they would repeat rows; types written by hand for the columns of a file |
| 0.13 | Units such as km and USD, which the compiler checks; joins with the latest earlier row, such as the rate of that day |
| 0.14 | Filters that skip parts of Parquet files, sorting tables larger than memory, `quartile explain`, which tells where a column comes from |
| 0.15 | Speed: small values take less memory, two or four rows are calculated at once, all cores write Parquet files |
| 0.16 | Speed: one pass over a large file for several results, `--watch` keeps what did not change, faster Parquet files, filters, groups by text and first rows |
| 1.0 candidate | Fixes only |
| 1.0 | Scripts that run with 1.0 keep working in every later 1.x version |

## When it is 1.0

Not on a date, but when all of this is true:

- there is no known bug that gives a wrong result
- a few people use Quartile for real work
- the documentation covers the whole language
- the syntax is settled

[What the language decides](docs/decisions.md) has the details that are easy to get wrong.

Until then, a new version can change the language. The release notes say what changed and how to adapt a script.
