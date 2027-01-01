# Quartile

**A compiled language for data that checks your script against your real data before running it.**

English | [Türkçe](README.tr.md) | [Playground](https://yigit-art.github.io/quartile/) | [Tutorial](https://yigit-art.github.io/quartile/learn.html)

> [!WARNING]
> Quartile is a young, pre-alpha project. The language will change, and it is not ready for work that matters.

In most data tools, a misspelled column fails halfway through a long run, and missing values quietly
change your averages. Quartile looks at the data first. The columns of your CSV file, their types and
their missing values are part of the type system:

```
load "people.csv"
    |> where age > 30
    |> show
```

```
error: `age` may be missing here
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
- **See what is wrong with a file first.** `quartile inspect file.csv` lists missing and repeated values,
  numbers far from the rest, numbers stored as text, and different spellings of the same thing.
- **Files can be larger than memory.** Large files are read in batches, only the columns a script uses. Filtering and
  grouping 650 million rows (19 GB) took 112 seconds and 0.5 GB of memory on a 4-core cloud machine.
- **Running totals and pivot tables.** `window` adds moving averages, ranks and the previous row to every row, and `pivot`
  knows the names of its new columns before anything runs.
- **Everyday statistics are steps.** `correlate`, `regress` and `compare` (for A/B tests) give tables with confidence
  intervals, and CI checks them against SciPy and statsmodels.
- **CSV, Excel, JSON and Parquet.** All of them are checked in the same way, and `save` writes them too.
- **The data can stay where it is.** `quartile schema` writes down the columns, types and gaps of your files. With that
  file, scripts are checked and tested without the data, and a run stops if the data has changed.
- **Steps of your own.** A function can take a table and give one back, and is then used like any other step.
- **Programs without an installation.** `quartile build report.qtl` makes one file that runs on a computer without Quartile.
- **It works with Python.** [`quartile.run(script, orders=df)`](python/README.md) takes pandas and Polars tables and gives
  one back.
- **Charts, too.** `bars`, `histogram` and `plot` draw in the terminal, or write an SVG image.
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

New to this? [Ten short lessons](https://yigit-art.github.io/quartile/learn.html) run in your browser. Then read the [language guide](docs/guide.md), or [Quartile for pandas users](docs/from-pandas.md).

For VS Code there is [an extension](editors/vscode) that suggests the columns of your files while you
write, underlines errors as you save, and runs scripts.

## Speed

One script on 5 million rows (140 MB of CSV): load the file, filter and compute a column with a
branch, group by 50 countries, then group by 100,000 customers and take the top 100. Whole program,
including start-up, median of 5 runs on a 4-core 2.3 GHz Xeon in the cloud:

| | Time |
|---|---|
| **Quartile 0.6.0** | **0.48 s** |
| Polars 2.2.0 | 0.49 s |
| pandas 3.0.5 | 2.61 s |

Single steps on 5 million rows that are already in memory, on the same machine, in milliseconds:

| | Quartile | Polars | pandas |
|---|---|---|---|
| filter and calculate | 14 | **5** | 170 |
| group, 100 thousand groups | **55** | 76 | 224 |
| group by two columns, 3 million groups | **150** | 218 | 1041 |
| group by text, 1 million groups | **105** | 120 | 899 |
| median of 50 groups | **55** | 91 | 199 |
| distinct values in 50 groups | 170 | **119** | 539 |
| sort by a number | **389** | 435 | 4688 |
| sort by text and a number | **321** | 1252 | 2538 |
| the 100 highest | 35 | **13** | 5310 |
| join with 100 thousand rows | **24** | 32 | 255 |
| join with 5 million rows | 277 | **162** | 1107 |
| change and search text | **33** | 106 | 265 |

This is one machine, times vary from run to run, and Polars does far more than Quartile. Loading a Parquet file
with a million different texts is also much faster in Polars. All three give the same results. The scripts are in
[`bench/`](bench); run them on your own computer.

## What is missing

There are no times of day and no databases. JSON and Excel files have to fit in memory, and
Excel and Parquet do not work in the browser version. Your own table functions cannot call themselves.
If one of these is what you need, [open an issue](https://github.com/yigit-art/quartile/issues) or build it.

## Contributing

A new built-in function is **one small Rust file**, and its example is its test.
[CONTRIBUTING.md](CONTRIBUTING.md) shows how, and lists things that are waiting for someone.

## How it is checked

The test suite runs on Linux, macOS and Windows, and results are compared with pandas on random tables. Reviews are
very welcome.

## License

MIT or Apache-2.0, as you prefer.
