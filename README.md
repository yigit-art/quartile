# Quartile

**A compiled language for data that checks your script against your real data before running it.**

English | [Türkçe](README.tr.md) | [中文](README.zh-CN.md) | [Playground](https://yigit-art.github.io/quartile/) | [Tutorial](https://yigit-art.github.io/quartile/learn.html) | [Gallery](https://yigit-art.github.io/quartile/gallery.html)

> [!WARNING]
> Quartile is a young, pre-alpha project. The language will change, and it is not ready for work that matters.

![A script is run, and Quartile stops before it starts, because some rows have no discount. The script gets a replacement, and a chart appears.](docs/demo.svg)

In most data tools, a misspelled column fails halfway through a long run, and missing values quietly
change your averages. Quartile looks at the data first. The columns of your CSV file, their types and
their missing values are part of the type system:

```
load "people.csv"
    |> where age > 30
    |> show
```

```
error[missing-value]: `age` may be missing here
 --> people.qtl:2:14
  |
2 |     |> where age > 30
  |              ^^^
  = help: 1 of 5 rows have no `age`; give a replacement with `age ?? ...`, or remove those rows first with `|> drop missing age`
```

Nothing ran. You decide what a missing age means, and then the script compiles to machine code.

## What it looks like

```
fn total(price: float, quantity: int, discount: float) -> float {
    price * quantity * (1 - discount)
}

let orders = load "orders.csv"

orders
    |> derive paid = total(price, quantity, discount ?? 0.0)
    |> group city {
        orders = count()
        revenue = sum(paid)
        typical = median(paid)
    }
    |> sort -revenue
    |> show

test "a discount lowers the price" {
    assert total(10.0, 2, 0.5) == 10.0
}
```

```
city      orders  revenue  typical
──────────────────────────────────
Nairobi        2     83.8     41.9
Istanbul       2     55.0     27.5
Lima           2     45.6     22.8
Osaka          2     45.1    22.55
```

- **Native code.** Row-by-row steps are fused into one loop, your own functions are inlined into it,
  and it runs on all cores. No interpreter, no garbage collector, no Python.
- **Errors before results.** Misspelled columns, mixed-up types and unhandled missing values are
  compile errors. Integer overflow and division by zero stop the program instead of giving a wrong number.
- **You can see where rows go.** `quartile run --trace` prints how many rows every filter and join kept.
- **Say what has to be true.** `expect price > 0, id is unique` shows the rows that are wrong before anything is
  saved, and `join cities on city expect one` stops when a join would repeat rows. `city in cities` is a
  rule, too, and `else save "wrong.csv"` keeps the rows that break one.
- **Units.** Say that a price is in USD and a distance in km, and adding them is an error before anything runs. `as mile` converts,
  and it costs nothing at run time.
- **The rate of that day.** `join rates on currency, latest day` finds the last rate on or before each order.
- **See what is wrong with a file first.** `quartile inspect file.csv` lists missing and repeated values,
  numbers far from the rest, numbers stored as text, and different spellings of the same thing.
- **Get a script that cleans it.** `quartile fix file.csv` turns these findings into steps that you read and change. Whatever
  would lose data stays switched off until you decide, and the file itself never changes.
- **See results while you write.** With `--watch`, a script runs again whenever you save it or its data.
- **Files can be larger than memory.** Large files are read in batches, only the columns a script uses. Filtering and
  grouping 650 million rows (19 GB) took 112 seconds and 0.5 GB of memory on a 4-core cloud machine. Filters skip the parts of a
  Parquet file that cannot fit, and `sort` uses the disk when memory is not enough.
- **Know where a number comes from.** `quartile explain report.qtl income` lists the files, columns and steps behind a column.
- **Running totals and pivot tables.** `window` adds moving averages, ranks and the previous row to every row, and `pivot`
  knows the names of its new columns before anything runs.
- **Everyday statistics are steps.** `correlate`, `regress` and `compare` (for A/B tests) give tables with confidence
  intervals, and CI checks them against SciPy and statsmodels.
- **CSV, Excel, JSON and Parquet.** All of them are checked in the same way, and `save` writes them too. A file can also be at a web address: `load "https://..."`, and `load "sales-*.csv"` opens many files as one table.
- **SQLite and PostgreSQL.** `load "shop.sqlite" table "orders"`, or `query "select ..."`. A script is checked against the columns that the database has right now, and never changes it.
- **See what changed.** `quartile diff old.csv new.csv` shows added, removed and changed rows and columns, whatever their order.
- **The data can stay where it is.** `quartile schema` writes down the columns, types and gaps of your files. With that
  file, scripts are checked and tested without the data, and a run stops if the data has changed.
- **Steps of your own.** A function can take a table and give one back, and is then used like any other step.
- **Programs without an installation.** `quartile build report.qtl` makes one file that runs on a computer without Quartile.
- **Notebooks.** `quartile jupyter` adds it to Jupyter, with [tables, charts and suggestions](docs/guide.md#notebooks).
- **It works with Python.** [`quartile.run(script, orders=df)`](python/README.md) takes pandas and Polars tables and gives
  one back.
- **Charts, too.** `bars`, `boxes`, `histogram` and `plot` draw in the terminal, or write an SVG image.
- **Reports to share.** `quartile report file.qtl` makes one HTML page with the tables, charts and text of a script.
- **Tests are built in.** Write `test` blocks next to your code and run `quartile test`.

## Try it

**[Try it in your browser](https://yigit-art.github.io/quartile/)**, with nothing to install, or install it:

```sh
# Linux and macOS
curl -fsSL https://raw.githubusercontent.com/yigit-art/quartile/main/install.sh | sh
```

```powershell
# Windows, in PowerShell
irm https://raw.githubusercontent.com/yigit-art/quartile/main/install.ps1 | iex
```

With [Rust](https://rustup.rs) 1.98 or newer, `cargo install --git https://github.com/yigit-art/quartile` works too.
Then:

```sh
quartile new hello && cd hello
quartile run main.qtl
```

New to this? [Ten short lessons](https://yigit-art.github.io/quartile/learn.html) run in your browser. Then read the [language guide](docs/guide.md) with its [reference](https://yigit-art.github.io/quartile/reference.html), or Quartile [for pandas users](docs/from-pandas.md) or [for SQL users](docs/from-sql.md). [What the language decides](docs/decisions.md) answers questions about missing values, rounding and joins.

For VS Code there is [an extension](editors/vscode) that suggests the columns of your files while you
write, underlines errors as you save, and runs scripts.

## Speed

One script on 5 million rows (140 MB of CSV): load the file, filter and compute a column with a
branch, group by 50 countries, then group by 100,000 customers and take the top 100. Whole program,
including start-up, median of 7 runs (3 for pandas) on a 4-core 2.3 GHz Xeon in the cloud:

| | Time |
|---|---|
| **Quartile 0.7.0** | **0.46 s** |
| Polars 2.2.0 | 0.51 s |
| DuckDB 2.0.1, from Python | 0.60 s |
| pandas 3.0.5 | 2.86 s |

Single steps on 5 million rows that are already in memory, on the same machine, in milliseconds:

| | Quartile | Polars | DuckDB | pandas |
|---|---|---|---|---|
| filter and calculate | **4** | 6 | 8 | 219 |
| group, 100 thousand groups | **50** | 69 | 91 | 258 |
| group by two columns, 3 million groups | **148** | 181 | 169 | 1365 |
| group by text, 1 million groups | **54** | 144 | 86 | 1215 |
| median of 50 groups | **45** | 78 | 72 | 236 |
| distinct values in 50 groups | **60** | 131 | 127 | 565 |
| sort by a number | **260** | 414 | 717 | 4666 |
| sort by text and a number | **199** | 1192 | 1402 | 1996 |
| the 100 highest | **2** | 12 | 10 | 4532 |
| join with 100 thousand rows | **9** | 31 | 11 | 220 |
| join with 5 million rows | **101** | 134 | 145 | 990 |
| latest of 1 million earlier rows | **135** | 494 | 373 | 2834 |
| change and search text | **28** | 124 | 61 | 326 |
| running total in 50 groups | **57** | 169 | 536 | 170 |
| moving average, 100 thousand groups | **84** | 337 | 471 | 3735 |
| rank in 50 groups | **114** | 298 | 426 | 2374 |
| previous value, 100 thousand groups | **74** | 404 | 271 | 209 |
| pivot, 50 rows and 19 columns | **58** | 133 | 127 | 299 |

This is one machine, and times vary from run to run; small joins take about as long in DuckDB. DuckDB is also up to about three times as fast on large Parquet
files that stay on disk, and both do far more than Quartile. DuckDB is made for SQL on tables that stay on
disk or in a database; here it works on tables in memory, sorts into a new table, and its window functions are told the order
of the rows, because SQL tables have none. For the latest earlier rows, the time of Polars and pandas contains the sorting
that they need first. Loading a Parquet file with millions of different texts is also about three times as fast in Polars. All give the same
results. The scripts are in [`bench/`](bench); run them on your own computer.

## What is missing

Times do not remember their zone. JSON files, Excel files and tables of databases have to fit in memory, and
Excel, Parquet and databases do not work in the browser version. Your own table functions cannot call themselves.
If one of these is what you need, [open an issue](https://github.com/yigit-art/quartile/issues) or build it. The [roadmap](ROADMAP.md) says what comes next.

## Contributing

A new built-in function is **one small Rust file**, and its example is its test.
[CONTRIBUTING.md](CONTRIBUTING.md) shows how, and lists things that are waiting for someone.

## How it is checked

The test suite runs on Linux, macOS and Windows, and results are compared with pandas on random tables. Reviews are
very welcome.

## License

MIT or Apache-2.0, as you prefer.
