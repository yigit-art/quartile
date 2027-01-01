# The Quartile guide

A script is a file ending in `.qtl`. `quartile run file.qtl` checks it, compiles it and runs it.
`#` starts a comment. A line end ends a statement, except inside `( )` and `[ ]`, after an operator,
and before `|>`.

## Values

| Type | Example | |
|---|---|---|
| `int` | `42`, `1_000_000` | 64-bit whole number |
| `float` | `3.5`, `1e-9` | 64-bit decimal number |
| `bool` | `true`, `false` | combined with `and`, `or`, `not` |
| `str` | `"text"` | joined with `+` |
| `date` | `@2026-12-31` | a day, without a time |

An `int` becomes a `float` where one is needed. Nothing else converts by itself; use `str`, `round`,
`to_int` and `to_float`.

`/` always gives a float. `//` divides and rounds down, and `%` is what is left, with the sign of the
divisor. A whole number that outgrows 64 bits, or a division by zero, stops the program with an error.

A date plus or minus a whole number is a date that many days away, and a date minus a date is the number of
days between them. `weekday(day)` and `month_start(day)` help with grouping, and `to_date` reads a text.
A column of a file holds dates when every value looks like `2026-12-31`.

Use `in` and `not in` to compare a value with a list, for example
`city in ["Lima", "Osaka"]` or `day not in [@2026-01-01, @2026-12-31]`.
As with `==`, the types must agree (whole numbers can be compared with floats), and missing values
must be handled first. An empty list never matches: `x in []` is false and `x not in []` is true.
The value on the left is evaluated once.

## Missing values

A type with `?`, such as `int?`, may be missing. It cannot be used until you say what missing means:

```
age ?? 0            # a replacement
age is missing      # or: age is not missing
|> drop missing age # leave those rows out; from here on, age is int
```

`missing` can also be a result: `if b == 0 { missing } else { a / b }`.
In a file, an empty cell, `NA`, `N/A`, `NaN` and `null` are missing. A float calculation that has no
answer, such as `sqrt(-1.0)`, gives NaN, which is stored and shown as missing.

## Variables, functions, loops

```
let rate = 0.2
let mut total = 0
total = total + 1

fn tax(price: float, rate: float) -> float {
    if price < 10 { return 0 }
    price * rate          # the last line is the result
}

for i in 0..3 { print(i, tax(100, rate)) }   # 0, 1, 2
while total < 5 { total = total + 1 }        # also: break, continue
let size = if total > 3 { "big" } else { "small" }
```

## Tables

```
let orders = load "orders.csv"      # next to the script
let rates = table {
    country = ["TR", "PE"]
    rate = [0.20, missing]
}
```

The file is read while compiling, so its columns are known to the compiler. Numbers with leading zeros,
such as `007`, stay text. A column name that is not a plain word goes in backquotes: `` `unit price` ``.

| File | |
|---|---|
| `.csv`, `.tsv` | |
| `.parquet` | smallest, and fastest to read |
| `.json`, `.jsonl`, `.ndjson` | a list of objects, or one object on each line |
| `.xlsx`, `.xlsm`, `.xlsb`, `.xls`, `.ods` | the first sheet, or `load "sales.xlsx" sheet "March"` |

In the installed version, add `.gz` to `.csv`, `.tsv`, `.json`, `.jsonl` or `.ndjson` for gzip compression.
For example, `load "sales.csv.gz" |> save "sales.jsonl.gz"` reads compressed CSV and writes
compressed JSON Lines. The whole input must fit in memory after decompression.

In a JSON file, an object inside an object becomes columns with a dot: `` `place.city` ``. Lists stay as text. A file
with one object that holds a single list of objects, such as `{"count": 2, "items": [...]}`, is read as that list. In
an Excel sheet, the first row that has values holds the names.

Parquet files bring their own types. Dates with a time become a `date` if the time is always midnight, and text
otherwise. Lists, groups and times of day cannot be read yet.

A pipeline passes a table through steps. It gives a new table and never changes the old one.

| Step | |
|---|---|
| `where price > 10 and city == "Lima"` | keeps the rows that match |
| `derive paid = price * 2, big = paid > 9` | adds or replaces columns; later ones can use earlier ones |
| `select a, b` / `drop a` | keeps or removes columns |
| `drop missing a, b` | removes the rows where one of these is missing |
| `rename new = old` | |
| `sort -paid, city` | `-` is largest first; missing values come last |
| `take 10` | the first rows |
| `group city { n = count(), total = sum(paid) }` | one row for each city |
| `summarize { n = count() }` | one row for the whole table |
| `compute mean(paid)` | a single value, as the last step |
| `join rates on country` | adds the columns of matching rows; rows without a match are left out |
| `left_join rates on country` | keeps rows without a match; the new columns may be missing |
| `correlate price, size` | how strongly each pair of columns goes together, from -1 to 1 |
| `regress price on size, rooms` | a linear model: what each column adds to the price |
| `compare revenue by variant` | the mean of each group, and its difference from the first one |
| `bars revenue by city` | a bar for each row, up to 40 |
| `boxes price by city` | a box plot for each city, up to 40 |
| `histogram price` | how many rows there are in each range of values |
| `plot revenue by day` | a line if `day` only goes up or is a date without repeats, otherwise dots |
| `show` | prints the first 20 rows |
| `save "out.csv"` | or `.tsv`, `.parquet`, `.json`, `.jsonl`, `.xlsx` |

Expressions can use columns, variables and your own functions. If a column and a variable have the same
name, the compiler asks you to rename the variable.

`quartile functions` lists every built-in function and aggregate with an example.

## Steps of your own

A function whose first parameter is a `table` works as a step:

```
fn best(t: table, n: int) -> table {
    t |> sort -price |> take n
}

fn income(t: table) -> float {
    t |> compute sum(price * quantity)
}

orders |> best(3) |> show
print(orders |> income)
```

`t |> best(3)` is the same as `best(t, 3)`. The function does not say which columns it needs. It is checked again for
every table you give it, so an error shows both the line in the function and the place where it was used. A
function can take more than one table, but it cannot call itself, and it cannot be used inside `where` or `derive`.

## Charts

`bars`, `boxes`, `histogram` and `plot` draw in the terminal as the last step of a pipeline.

```
orders |> group city { income = sum(price) } |> sort -income |> bars income by city
```

```
income by city

   Osaka  ██████████████████████████████████████████████████ 20
Istanbul  ██████████████████████████████████████████▌ 17
    Lima  ████████████████████████████████████████ 16
 Nairobi  █████████████████████████████████████▌ 15
```

Add a file name for an image that goes into a page or a report: `bars income by city to "income.svg"`. In a
browser, it shows the exact numbers when you point at a bar or a dot.

To compare prices across cities, give `boxes` the individual orders. It groups the rows for you.

```
orders |> boxes price by city
orders |> boxes price by city to "price.svg"
```

The box holds the middle half of the prices. Its ends are the first and third quartiles, with a line at
the median. The terminal also prints the median on the right. Quartiles use linear interpolation, as in
pandas by default. For two prices of 4 and 12 the box runs from 6 to 10 and the median is 8.

Each whisker reaches the furthest price within 1.5 box widths of that end. Dots show prices beyond it.
One price gives a single line. All groups share a scale. The first 40 cities are shown in the order
they appear, counting every order for those cities. Point at a box in the SVG to see its numbers.

## Files larger than memory

There is nothing to switch on. Quartile reads files of 1 GB or more in batches for uncompressed CSV, TSV and Parquet.
Checking the script reads the file once for its columns. Every pipeline that starts from it reads it again,
taking only the columns it uses. A Parquet file is read one row group at a time. `where`, `derive`, `group`, `summarize`, `compute`, `take`, and a final `show` or `save` need no more
memory for a longer file. The other steps, and `median` and `distinct`, keep the rows and columns that reach them, so put `where`
and `select` first. A large table on the right side of a `join` is read into memory as a whole.

If several pipelines need the same few columns, name that smaller table once, and it stays in memory:
`let paid = load "sales.csv" |> where price > 0 |> select city, price`.

## Statistics

`correlate`, `regress` and `compare` take columns of numbers and give a table, so you can go on with it:

```
load "visits.csv"
    |> derive is_b = variant == "B"
    |> regress seconds on pages, is_b
    |> where p_value < 0.05
    |> show
```

`low` and `high` are the ends of the 95% confidence interval. `p_value` says how often chance alone would give
an estimate at least this far from zero. Yes-or-no columns count as 1 and 0, so `compare bought by variant` is an
A/B test of a rate: `mean` is the share that bought.

- `regress` is ordinary least squares with an intercept. `r_squared` is the share of the variation that the
  whole model explains; it is the same in every row.
- `compare` is Welch's t-test of each group against the first one in sorted order. It relies on averages, so be
  careful with fewer than about 30 rows in a group, or a rate close to 0 or 1. With many groups, some will
  look different by chance.
- Missing values are not dropped silently: say `drop missing seconds` first.

## A first look at a file

`quartile inspect people.csv` shows every column with its type, missing and distinct values and range, and
lists what looks wrong: rows that are exact copies, identifiers that repeat, numbers far from the rest,
numbers or dates that are read as text because of a few odd values, words like `unknown` that stand for a
missing value, spaces around values, and different spellings of one thing. A finding is a reason to look,
not a verdict. It reads the file and changes nothing.

## From Python and other programs

The [Python package](../python/README.md) runs a script on pandas, Polars or pyarrow tables and gives a table back.
Other programs can do the same on the command line:

```sh
quartile run report.qtl --let orders=/data/orders.parquet --result out.parquet
```

`--let` gives the script a table under that name, and `--result` saves the table of the pipeline at its end.

## Programs that run without Quartile

```sh
quartile build report.qtl --out report
```

makes one file, about 15 MB, that runs on a computer with the same system and without Quartile. It holds the script
and the compiler. Data files are not inside: the program looks for them next to itself, and checks them when it
starts. `--folder DIR` lets it look somewhere else. `--let` and `--result` work as above.

For another system, download Quartile for that system, and pass its program:
`quartile build report.qtl --base quartile.exe --out report.exe`.

## Tests

```
test "small orders are not taxed" {
    let t = table { price = [5.0, 100.0] }
    let total = t |> derive x = tax(price, 0.2) |> compute sum(x)
    assert total == 20.0
}
```

`quartile test file.qtl` runs them. A test sees the functions of the file, but not its variables.

## Seeing what happened

`quartile run file.qtl --trace` prints, for every step, how many rows were kept and how long it took.
`QUARTILE_THREADS=1` turns off the use of several cores. Sums of floats can differ in the last digits
between different numbers of threads.
