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
| `datetime` | `@2026-12-31 14:30` | a day with a time, down to a microsecond; seconds can follow |

An `int` becomes a `float` where one is needed. Nothing else converts by itself; use `str`, `round`,
`to_int` and `to_float`.

`/` always gives a float. `//` divides and rounds down, and `%` is what is left, with the sign of the
divisor. A whole number that outgrows 64 bits, or a division by zero, stops the program with an error.

A date plus or minus a whole number is a date that many days away, and a date minus a date is the number of
days between them. `weekday(day)` and `month_start(day)` help with grouping, and `to_date` reads a text.
A column of a file holds dates when every value looks like `2026-12-31`. `add_months(day, 1)` keeps the day of the month, or takes
the last one of a shorter month: one month after January 31 is February 28.

Columns with values such as `2026-12-31 14:30`, `2026-12-31T14:30:05.25` or `2026-12-31T14:30:00+03:00` hold times, of the type
`datetime`:

```
load "visits.csv"
    |> where came >= @2026-03-01 and hour(came) < 12
    |> derive day = to_date(came), waited = minutes_between(came, left)
    |> group day { visits = count(), waited = mean(waited) }
    |> show
```

- A date fits wherever a time does, and means its midnight.
- `to_date`, `hour_start` and `month_start` make groups by day, hour and month. `hour`, `minute`, `second`, `weekday`, `day`, `month`
  and `year` give parts of a time.
- `add_hours`, `add_minutes`, `add_seconds` and `add_months` move a time, and a whole number that is added moves it by days.
  `hours_between`, `minutes_between` and `seconds_between` measure; one time minus another is the number of days, such as `0.5`.
- A time has no time zone. Where a file gives one, such as `Z` or `+03:00`, the time is turned into UTC, and the zone is not kept.
- `to_zone(at, "Europe/Istanbul")` gives what clocks there show at a time in UTC, and `to_utc(shown, "Europe/Istanbul")` goes back.
  When summer time starts and ends, clocks skip an hour and show another one twice; `to_utc` gives missing for both, so the
  compiler asks what to do. The rules of the zones are part of the program, so they do not depend on the computer.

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
answer, such as `sqrt(-1.0)`, gives NaN, which is stored and shown as missing. One whose result is too large for a float,
such as `1e308 * 10.0`, gives `inf`.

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
| `.csv`, `.tsv` | cells with `,` between them, or `;` if the header has no comma; `.tsv` with tabs |
| `.parquet` | smallest, and fastest to read |
| `.json`, `.jsonl`, `.ndjson` | a list of objects, or one object on each line |
| `.xlsx`, `.xlsm`, `.xlsb`, `.xls`, `.ods` | the first sheet, or `load "sales.xlsx" sheet "March"` |
| `.sqlite`, `.sqlite3`, `.db`, `.db3` | see [Databases](#databases); they can be read, but not written |

In the installed version, add `.gz` to `.csv`, `.tsv`, `.json`, `.jsonl` or `.ndjson` for gzip compression.
For example, `load "sales.csv.gz" |> save "sales.jsonl.gz"` reads compressed CSV and writes
compressed JSON Lines. The whole input must fit in memory after decompression.

### Many files as one table

`load "sales-*.csv"` reads all files next to each other whose names fit, in the order of their names: `*` is any text,
and `?` is one character. Any of the formats above will do. Columns go together by name. A column that a file does not
have is missing in its rows, and a whole number in one file and a fraction in another become a `float`. If a column is
text in one file and a number in another, the error names both files. Do not save into a name that fits the pattern,
or the next run reads that file too.

### Types written by hand

The type of a column in a CSV file is the one that fits all its values, so a single bad cell makes a column of numbers text.
If you know better, say so:

```
load "sales.csv" with amount: float, day: date, code: str, discount: float?
```

- If a cell does not fit, the script does not start, and the error shows the cell and its line.
- Without a `?`, no value may be missing. With one, the column counts as one that can have gaps, even if this file has none.
- `str` keeps the text just as it is in a CSV file, such as `1.50`.
- Columns that are not listed get their type from the file as always. It works with every kind of file, and with many files as one.

### Numbers and dates written in another way

A file may have `1.234,5` or `31/12/2026`. These stay text until you say how to read them:

```
load "sales.csv" with amount: float "1.234,5", sold: int "1.234", day: date "day/month/year"
```

- For a number, write any example with the marks of the file. `"1,234"` alone is an error for a `float`, because it could be both
  1.234 and 1234.
- For a date, the words `year`, `month`, `day`, `hour`, `minute` and `second` say the order, as in
  `datetime "day.month.year hour:minute"`. The year has four digits.
- A cell that does not fit stops the script before it starts: `12/31/2026` has no month 31, and `1.23` has too few digits after the dot
  for thousands. Nothing is tried in a second way.

If you only write `day: date`, the error shows which ways fit every cell, and what the first one would be in each.

### Text that is not UTF-8

```
load "old.csv" encoding "windows-1254" with price: float "1.234,5"
```

This works for CSV, TSV and JSON, under the [names that browsers use](https://encoding.spec.whatwg.org/#names-and-labels). A file that
starts with the mark of UTF-16 needs nothing, since the mark is no guess. Otherwise the script does not start if a file is not UTF-8, and the error
shows the same place of the file in two usual encodings. Files are always saved as UTF-8.

### What files say about their types

In a JSON file, an object inside an object becomes columns with a dot: `` `place.city` ``. Lists stay as text. A file
with one object that holds a single list of objects, such as `{"count": 2, "items": [...]}`, is read as that list. In
an Excel sheet, the first row that has values holds the names.

Parquet files bring their own types. Dates with a time become a `date` if the time is always midnight, and a `datetime`
otherwise. Lists, groups and times of day cannot be read yet.

A pipeline passes a table through steps. It gives a new table and never changes the old one.

| Step | |
|---|---|
| `where price > 10 and city == "Lima"` | keeps the rows that match |
| `derive paid = price * 2, big = paid > 9` | adds or replaces columns; later ones can use earlier ones |
| `select a, b` / `drop a` | keeps or removes columns |
| `drop missing a, b` | removes the rows where one of these is missing; without names, where any column is |
| `rename new = old` | |
| `sort -paid, city` | `-` is largest first; missing values come last |
| `distinct city` | the first row for each city; `distinct` alone leaves out rows that are exact copies of an earlier one |
| `take 10` | the first rows |
| `group city { n = count(), total = sum(paid) }` | one row for each city |
| `summarize { n = count() }` | one row for the whole table |
| `compute mean(paid)` | a single value, as the last step |
| `window city { total = running_sum(paid) }` | adds columns that look at other rows, and keeps every row |
| `pivot city by year { sum(paid) }` | one row for each city, one column for each year |
| `unpivot jan, feb to month, paid` | the reverse: one row for each of the columns |
| `complete day every day by city` | adds a row for each day that no row has; see [Days that no row has](#days-that-no-row-has) |
| `join rates on country` | adds the columns of matching rows; rows without a match are left out |
| `left_join rates on country` | keeps rows without a match; the new columns may be missing |
| `expect price > 0, id is unique` | stops the script if the data is not like this; see [Rules for the data](#rules-for-the-data) |
| `describe price, size` | the main numbers of each column; without names, of all columns |
| `correlate price, size` | how strongly each pair of columns goes together, from -1 to 1 |
| `covariance price, size` | how much each pair of columns varies together |
| `regress price on size, rooms` | a linear model: what each column adds to the price |
| `compare revenue by variant` | the mean of each group, and its difference from the first one |
| `compare after to before`, `compare price to 20` | the mean difference from another column, or from a number |
| `bars revenue by city` | a bar for each row, up to 40 |
| `boxes price by city` | a box plot for each city, up to 40 |
| `histogram price` | how many rows there are in each range of values |
| `plot revenue by day` | a line if `day` only goes up or is a date without repeats, otherwise dots |
| `show` | prints the first 20 rows |
| `save "out.csv"` | or `.tsv`, `.parquet`, `.json`, `.jsonl`, `.xlsx` |

Expressions can use columns, variables and your own functions. If a column and a variable have the same
name, the compiler asks you to rename the variable. The name of a table is no problem.

A column in `group`, `summarize` and `pivot` can only use other columns inside an aggregate. In `group` and `summarize`, it
can calculate with several of them:

```
trips |> group month { speed = sum(miles) / sum(hours), share = sum(tip) / sum(price) * 100 }
```

### Rules for the data

`expect` says what has to be true. If it is, the table goes on unchanged. If it is not, the script stops, and nothing after that
step is saved:

```
load "orders.csv"
    |> expect price is not missing, price > 0, id is unique, (customer, day) is unique
    |> save "checked.csv"
```

```
error[broken-rule]: the data is not as `expect` on line 2 says
  `price > 0` is false for 2 of 5 rows: row 2 (price = -3.0), row 3 (price = 0.0)
  `id is unique` is false: id = 3 (2 rows)
```

A rule is anything that is true or false for a row, or `is unique`, for which two missing values count as the same. After
`price is not missing`, the compiler knows that there are no gaps, as after `drop missing price`. To go on without the wrong
rows, use `where` instead.

**Values that another table has.** `city in cities` says that every city is also in the column `city` of the table `cities`, and
`(city, day) in prices` that both are there in the same row. The message counts the rows for each value that is not:

```
let cities = load "cities.csv"
load "orders.csv" |> expect city in cities |> show
```

```
error[broken-rule]: the data is not as `expect` on line 2 says
  `city in cities` is false for 3 of 800 rows: city = Lma (2 rows), city = Osaka (1 row)
```

If the columns have different names, `rename` one first. If a city can be missing, the rule `city is not missing` has to come before.

**Keeping the wrong rows.** With `else save "wrong.csv"` after the last rule, the rows that break one of them go to that file, in
any format that `save` knows. The script still stops. If no row is wrong, the file has none, so nothing old stays in it:

```
orders |> expect price > 0, id is unique else save "wrong.csv" |> save "checked.csv"
```

Rules after `price is not missing` only run if that one is true, since they can use `price` without a gap. Then the file has the
rows that the message is about.

### What a join may find

`join` gives a row for every match, so a second row for Lima in `cities` doubles the orders from Lima, and every sum after
that is too large. `expect one` rules that out:

```
orders |> join cities on city expect one
```

The script stops if a row finds several rows in `cities`, or, except with `left_join`, if it finds none. Three other endings say
only how the rows go together, and rows without a match are fine:

| | the script stops if |
|---|---|
| `expect many to one` | a row finds several rows in the other table |
| `expect one to many` | two rows find the same row in the other table |
| `expect one to one` | either of these happens |

Without them,
`quartile check` tells you when a file has such rows, and `--trace` shows how many rows had several matches.

`quartile functions` lists every step, built-in function, aggregate and window function with an example. The
[reference](https://yigit-art.github.io/quartile/reference.html) on the web is the same list.

### What is checked when

| When | What | What it means |
|---|---|---|
| Before the script runs, also without the data | names, types, missing values, units, patterns | With `--schema`, this is about the schema file. If the data is different, `run` says so before it starts. |
| Before the script runs, with the data | the types of the columns, whether they have gaps, and the values that `pivot` turns into columns | All of a file is read for this, except large Parquet files: what they say about their columns is believed here. If a part that is read later is different, the script stops. |
| While it runs | the rules of `expect` and of joins, whole numbers that get too large, divisions by zero, texts that are no number or date, files that change | Only the rows that get there are looked at. |

So `quartile check` does not say that a rule is true. It says that the script fits the data, and the rules are for the values. And a
rule after a `where` says nothing about the rows that the `where` left out, which may not even have been read.

`quartile run file.qtl --rules` shows at the end what each rule looked at, also if the script stopped:

```
rule            on      rows looked at  result
──────────────────────────────────────────────────────────
price > 0       line 2             800  fine
id is unique    line 2             800  1 value more than once
city in cities  line 5               0  not reached
```

### The latest value before

Some tables only have a row when something changes, such as a price list or exchange rates. `latest` in front of the last key
finds the row with the latest value that is not after the one on the left:

```
orders |> join rates on currency, latest day
```

An order of 9 January gets the rate of 5 January if there is none in between. The other keys have to be equal, and `latest`
also works alone: `on latest day`. It takes a date, a datetime or a number. Every row gets at most one match; if the other
table has that day twice, its last row counts. Neither table has to be sorted. An order before the first rate has no match: `join`
leaves it out, and `left_join` keeps it without a rate. To see which day was found, copy it first, such as
`let rates = rates |> derive since = day`, and then `derive age = day - since` shows how old the rate is.

## Units

A column of numbers does not say whether it holds liras or dollars. You can say it with `units`, and then the compiler
follows it through the script:

```
load "trips.csv"
    |> units price: TRY, distance: km, duration: hour
    |> derive speed = distance / duration          # in km/hour
    |> derive per_km = price / distance            # in TRY/km
    |> where price > 100
    |> show
```

`derive x = price + distance` is now an error, before anything runs:

```
error[wrong-unit]: this is in km, but the other side is in TRY
```

- Adding, subtracting and comparing need the same unit on both sides. Multiplying and dividing make a new one.
- A number that is written out takes the unit of the other side, as in `price > 100`. A column or a variable without a unit
  does not: say what it is in.
- `distance as mile` converts. `tip as TRY` gives a unit to a number that has none. In `as`, a unit with more than one part
  needs brackets: `speed as (m/second)`. `as` comes before `*` and `/`, so write `(a / b) as km`.
- `distance / (1 as km)` is a plain number again, for functions such as `ln`. If everything cancels out, as in a mile divided by a
  km, `as number` gives the ratio.
- Aggregates know units too: `sum` and `mean` keep them, and `variance` squares them. So do windows, `compare` and charts, which write
  the unit next to the name. In the results of `regress` and `correlate` every row can have another one, so they show plain numbers.

Currencies have their usual codes, but no rates, because rates change. Use your own, and the units say whether you multiplied
the right way around:

```
let rates = load "rates.csv" |> units rate: TRY/USD
orders |> units amount: USD
    |> join rates on currency, latest day
    |> derive lira = amount * rate                 # in TRY
    |> show
```

`quartile units` lists all units. Make your own at the start of a script or a file with functions, with or without a size:

```
unit bottle
unit crate = 24 bottle

fn empty(sold: float in crate) -> float in bottle { sold as bottle }
```

Files have no units, so `save` writes plain numbers. Units are checked while the script is compiled and cost nothing when it
runs. Months, years and degrees are not in the list: the first two have no fixed length, and a temperature needs more than a
factor. `unit celsius` gives you one that is never converted.

## Looking at other rows

`window` adds columns whose values depend on other rows, such as a running total or the value of the day before. Rows
count in the order that the table has, so sort it first:

```
orders
    |> sort day
    |> window city {
        so_far = running_sum(price)
        before = previous(price)
        week = moving_mean(price, 7)
        place = rank(-price)
        all = sum(price)
    }
    |> derive share = price / all
```

Every city is looked at by itself. Without a column, as in `window { ... }`, the whole table is one group. The rows stay as
they are, in the same order.

| | |
|---|---|
| `row_number()` | 1, 2, 3, ... |
| `rank(price)` | the place by size, 1 for the smallest; equal values share a place; `rank(-price)` starts from the largest |
| `previous(price)`, `next(price)` | the value one row earlier or later, or 7 rows with `previous(price, 7)` |
| `change(price)` | the value minus the previous one, or the one 7 rows earlier with `change(price, 7)` |
| `running_sum`, `running_mean`, `running_min`, `running_max` | over all rows up to this one |
| `moving_sum`, `moving_mean`, `moving_min`, `moving_max` | over this row and the ones before it: `moving_sum(price, 7)` takes 7 rows |
| `sum(price)`, `mean(price)`, ... | every aggregate works here, too, and gives all rows of a group the same value |

The first row has no previous one, and a moving average over 7 rows has no result before the seventh. These values
are missing, so the compiler asks what they should be before you calculate with them: `before ?? 0`.

## Pivot tables

```
orders |> derive month = month_start(day)
       |> pivot city by month in [@2026-01-01, @2026-02-01] { sum(price) }
```

```
city      2026-01-01  2026-02-01
────────────────────────────────
Istanbul        17.0     missing
Lima             8.0         8.0
```

`pivot` makes one row for each `city` and one column for each `month`. Each cell holds the aggregate of the rows that
belong to it. If there are none, it is missing, or 0 for `count()`. There can be more than one column before `by`.

The compiler has to know the columns before the script runs. For a column that comes straight from a file, it looks the
values up, so `pivot city by product { sum(price) }` needs no list. The columns are then all values in the file, in order, even
if an earlier `where` removed some of their rows. For a calculated column, like `month` above, list the values after `in`; rows
with other values are left out. A name that is not a plain word goes in backquotes, as in `` derive x = `2026-01-01` ?? 0.0 ``.

`unpivot jan, feb to month, price` goes the other way: each row becomes two, with the name of the old column in `month` and
its value in `price`. The other columns are repeated.

## Days that no row has

A group by day has no row for a day without sales, and then a chart or a moving mean looks as if that day did not exist.
`complete` adds these rows:

```
orders
    |> group city, day { n = count() }
    |> complete day every day by city
    |> derive n = n ?? 0
```

Every city gets a row for each day from the first to the last one in the whole table. The other columns are missing in the new
rows, so the compiler asks for a value, and nothing turns into 0 by itself. `every` can be `minute`, `hour`, `day`, `week`, `month`,
`quarter` or `year`; for months and longer, the values have to be the first day of one, as `month_start` gives them. Weeks count from
the first day. `complete day every day from @2026-01-01 to @2026-12-31 by city` goes at least that far. The rows come out by city and
then by day.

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

### From another file

Functions that more than one script needs go in a file of their own:

```
import tax, best from "helpers.qtl"
```

Only functions are taken from the file. The rest of it does not run, so it can have its own tests and examples. Its
other functions stay private: two files can each have a function with the same name, and an error says which file it
means. The path starts at the file with the `import`. Data is always looked for next to the script that runs, also by
a `load` inside an imported function. `quartile build` puts the imported files into the program. Web addresses are refused,
because a script should not run code that can change without you.

The words `import`, `match`, `type`, `struct`, `enum` and `const` cannot name functions or variables, so that later versions
can use them. Columns can have these names.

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

## A report to share

```sh
quartile report sales.qtl
```

runs a script and makes `sales.html`, one page with everything that the script shows: tables with up to 100 rows, charts that
give the exact numbers when you point at them, and what `print` writes. A printed line that starts with `#` is a heading:

```
print("# How the shop is doing")
print("There were", orders |> compute count(), "orders.")
orders |> group city { income = sum(price) } |> bars income by city
```

The page needs no other files and no connection, so it can be sent as it is. It holds the script, folded away at its end;
`--no-script` leaves that out. [`examples/report.qtl`](../examples/report.qtl) is a longer one.

## Checking without the data

A script is checked against its files, so these have to be there. Where they are not, such as in the tests of a repository, or
because the data is large or private, a schema file can stand in for them:

```sh
quartile schema report.qtl                          # makes report.schema
quartile check report.qtl --schema report.schema    # reads no data
quartile test report.qtl --schema report.schema
```

The schema file says which columns there are:

```
"orders.csv"
    city: str in ["Lima", "Osaka"]
    price: float
    discount: float?
```

It holds no rows, and only the values of columns that `pivot` turns into columns, after `in`. It is meant to be read and
changed: with a `?` after a type that has no gaps today, the script has to say what it does when there are some.

With `quartile run report.qtl --schema report.schema`, the data is read, and the script stops before it starts if a column is
gone, has another type, or has missing values where the schema allows none. New columns are fine.

## Files on the web

```
load "https://raw.githubusercontent.com/allisonhorst/palmerpenguins/main/inst/extdata/penguins.csv"
    |> group species { penguins = count() }
    |> show
```

An `https` or `http` address works like the name of a file, in all formats. The script is checked against that file, too, so a
column that the publisher renames shows up before anything runs.

Quartile keeps a copy and asks the server each time whether the file has changed, so a large file is only sent again when
it is new. Copies that were not used for 30 days are deleted. They are in the cache folder of your system, or in the one that
the variable `QUARTILE_CACHE` names. Addresses that need you to sign in do not work.

In the playground, a file can only be read if its server allows that for other pages, as GitHub does for raw files.

## Databases

```
load "shop.sqlite" table "orders"
load "postgres://ada@db.example.com/shop" table "orders"
load "postgres://ada@db.example.com/shop" query "
    select city, price, discount
    from orders
    where day >= '2026-01-01'
"
```

SQLite databases are files, and PostgreSQL databases have an address. Take a whole `table`, or a view, by its name, or write a
`query` in SQL, which may go over several lines. If a database has only one table, its name is not needed. The script is
checked against the columns that the database has at that moment, so a column that someone renames or that starts to have
gaps shows up before anything runs.

The rows are kept in memory. Let a `query` choose the rows and columns of a large table, and do the rest in Quartile.
Quartile never changes a database: a query that would is refused. In PostgreSQL, the query runs in a transaction that can only read.

A password does not belong in a script. Put it in the environment variable `PGPASSWORD`. Connections to other computers are
encrypted, and the server has to show a certificate that your system trusts, or that the file named in `PGSSLROOTCERT` confirms.
For a server without encryption in a network that you trust, add `?sslmode=disable` to the address.

SQLite does not hold columns to their types, so they get the type that fits every value, as in a CSV file. PostgreSQL brings its types:
`numeric` becomes `float`, times become `datetime` in UTC, or a `date` if all of them are midnight, and types such as `uuid`, `json`
and arrays become text. Columns with binary data cannot be loaded.

To check a script where the database cannot be reached, for example in CI, use a [schema file](#checking-without-the-data).

## Files larger than memory

There is nothing to switch on. A CSV, TSV or Parquet file of 1 GB or more, unless it is compressed with gzip, is not kept in memory. The same goes for many files that have
this size together. Checking the script reads it
once for its columns, and a pipeline that starts from it reads it again, in batches, taking only the
columns it uses. Later pipelines on the same file, outside of `if` and loops, read along with the first one if they end in `group`, `summarize`,
`compute`, `show` or `save`, so ten results can take about as long as one. A Parquet file is read one row group at a time; it is packed so well that it can
count as large long before 1 GB. `where`, `derive`, `join`, `group`, `summarize`, `compute`, `take`, and a final `show` or `save` need no more
memory for a longer file. The other steps, such as `window` and `pivot`, and the aggregates `median` and `distinct`, keep the rows and columns that reach them, so put `where`
and `select` first. So does a step of your own that is not the first one in the pipeline. A large table on the right side of a `join` is read into memory as a whole.
`--trace` says how much such a step keeps. If it is more than there is, the script stops and names the step; on Linux, it asks before
each large piece of memory, as the system would end the program without a word.

**Filters skip what they can.** A Parquet file says the lowest and the highest value of each of its row groups. A `where` at the
start of a pipeline that compares a column with a value, such as `where day >= @2026-03-01`, leaves out the groups
that cannot have such a row, without reading them. This helps most when the file is sorted by that column, and `--trace` shows how many
rows were left out. Of the other groups, the columns of such a `where` are read first, and the rest only if a row stays.
A condition on a calculation, such as `month(day) == 3`, needs a look at every row.

**`sort` goes to disk when it has to.** Rows that fit in a good half of the free memory are sorted there. If there are more, sorted
parts go to a temporary file, and the next steps read them in order. Saving the result needs no more memory than that. The file needs 8 bytes for
each value and is gone when the program ends, however it ends. It is in `/var/tmp`, or in the folder that `TMPDIR` names; on Windows, `TEMP`.
`QUARTILE_MEMORY=4GB` sets how much a table may take before it is sorted on disk; the program itself needs about as much again. Each different text is still kept in memory
once. With a `take` right after the `sort`, only the rows that can be among the first are kept.

**The file has to stay as it is** while the script runs. If its size or the time of its last change is different, the script stops instead of
mixing old and new rows.

If several pipelines need the same few columns, name that smaller table once, and it stays in memory:
`let paid = load "sales.csv" |> where price > 0 |> select city, price`.

## Statistics

`describe`, `correlate`, `covariance`, `regress` and `compare` give a table, so you can go on with it:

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
- `compare after to before` is the paired t-test, for two values of the same person or thing in each row, and `compare price to 20` is the t-test
  against a fixed number. `low` and `high` are the ends of the interval for the difference.
- `covariance` and `std` divide by one less than the number of rows.
- `describe` also takes columns with gaps, and counts them in `missing`. `rows` are those with a value, and `q1` and `q3` the quarters. For texts
  and dates only the counts make sense, so the rest is missing.
- Elsewhere, missing values are not dropped silently: say `drop missing seconds` first.

`quantile(price, 0.9)` is the price that 90% of the rows are below, in `group`, `summarize`, `compute`, `window` and `pivot`. Between two prices it
is in proportion, as in pandas, NumPy and Excel's `PERCENTILE.INC`. The share is written out as a number from 0 to 1.

The results are compared with those of pandas, SciPy and statsmodels in [`tests/programs/reference.qtl`](../tests/programs/reference.qtl).

## Patterns in text

A pattern, or regular expression, describes what a part of a text looks like:

```
load "orders.csv"
    |> where matches(note, r"^order \d+")
    |> derive number = extract(note, r"order (\d+)")
    |> derive note = replace_matches(note, r"\s+", " ")
    |> show
```

- `matches` says whether the pattern fits some part of the text. Put it between `^` and `$` if it has to fit all of it.
- `extract` gives the first part that fits, or what is in the first brackets of the pattern if it has any. If nothing fits, the result is missing.
- `replace_matches` replaces every part that fits. In the new text, `$1` is what the first brackets found, and `$0` is the whole part.
- In `r"..."`, a backslash means itself, which patterns need often. It works for other texts, too, such as `r"C:\new"`.
- `(?i)` at the start ignores the difference between capital and small letters. `\d`, `\w` and `\b` know the digits and letters of all languages.

A pattern that does not work is an error before the script runs. The time that a pattern takes only grows with the length of the text, so none of them
can hang a script. In return, a pattern cannot refer to an earlier part of its own match or look ahead. The syntax is that of Rust's
[`regex`](https://docs.rs/regex/latest/regex/#syntax).

## A first look at a file

`quartile inspect people.csv` shows every column with its type, missing and distinct values and range, and
lists what looks wrong: rows that are exact copies, identifiers that repeat, numbers far from the rest,
numbers or dates that are read as text because of a few odd values, words like `unknown` that stand for a
missing value, spaces around values, and different spellings of one thing. A finding is a reason to look,
not a verdict. It reads the file and changes nothing.

## Cleaning a file

`quartile fix people.csv` turns what `inspect` finds into a script, `people_clean.qtl`:

```
load "people.csv"

    # `city` spells the same thing in several ways: "Lima" (41), "LIMA" (2).
    |> derive city = if city in ["LIMA"] { "Lima" } else { city }

    # `joined` looks like dates that are not written as year-month-day, such as "31/12/2026" in row 1.
    |> derive joined = to_date(slice(joined, 6, 4) + "-" + slice(joined, 3, 2) + "-" + slice(joined, 0, 2))

    # The rest needs your decision, because rows, columns or values could get lost. Remove the `#`
    # in front of a step to use it.

    # 2 rows are exact copies of an earlier one, such as row 13 of row 12.
    # |> distinct

    |> save "people_clean.csv"
```

Read it, change what does not fit, and run it. Steps that only change how a value is written are switched on: spaces around
it, several spellings of one thing, and numbers and dates that are written as text, also with a currency, as in `$1,200.50`, or the
European way, as in `1.200,50`. A step that would lose something, or that is not clear, such as whether `01/02/2026` is in January
or February, is a comment until you decide.

The file itself never changes, and the script can run again on a newer one. An existing script is not overwritten;
`--out` gives the new one another name.

## Running again after each change

`quartile run report.qtl --watch` runs the script, and again whenever the script or one of its data files is saved. Keep it open
next to your editor. It works with `check`, `test` and `report` as well, and Ctrl+C stops it. Files at web addresses and databases on a
server are not watched.

Steps that did not change are not run again, so a new result is there almost at once, also with millions of rows. What a step made is kept in the
same folder as copies of [files from the web](#files-from-the-web), at most 2 GB, and removed afterwards, at the latest when Quartile runs again. It is only used for the same steps on the same files;
`--trace` tells which ones.

## The same form for every script

`quartile fmt report.qtl` gives a script the usual spaces and indents. Several files can follow, and `quartile fmt -` reads a
script from its input and prints it, for editors. In CI, `quartile fmt --check *.qtl` changes nothing and fails if a script
is not in this form.

- A step that starts a line is indented by four spaces, and so is what stands between `{` and `}`.
- Comments stay where they are, and several empty lines become one.
- Where a line ends stays your choice: no line is split or joined.

Only spaces can change. Before it writes a file, Quartile compares all words and comments with those of the old one. A script with a
mistake in its syntax is left as it is.

## What an error means

Each error starts with a name, as in `error[missing-value]`. `quartile why missing-value` explains it, with a script that causes it
and one that works. [All of them](errors.md) are on one page, and VS Code links to it.

## Warnings

`quartile lint report.qtl` warns of what is allowed, but probably not meant. It only looks at the script, so it needs no data.

```
warning[hidden-variable]: this makes a second `total`, and the one outside this block stays as it is
 --> report.qtl:4:9
  |
4 |     let total = total + i
  |         ^^^^^
  = help: leave out `let` to change that one, or choose another name: `total = ...`
```

| Warning | What it finds |
|---|---|
| `unused-variable` | nothing uses a variable; a name that starts with `_`, such as `_total`, is never one |
| `unused-function` | nothing uses a function, in a script that also does something itself |
| `unused-import` | nothing uses what an `import` brings |
| `hidden-variable` | `let` in a block makes a second variable with the same name |
| `needless-mut` | a variable with `mut` never changes |
| `no-effect` | nothing uses a value or a table, or `derive` gives a column its own value |
| `same-sides` | both sides of a comparison, `and`, `or`, `-`, `/`, `//` or `%` are the same |
| `constant-condition` | a condition is just `true` or `false` |
| `unreachable` | something comes after `return`, `break` or `continue` |

If a warning is wrong, write `# lint: ignore` at the end of the line or above it, best with the reason:
`# lint: ignore, as other scripts import this`. In CI, `quartile lint *.qtl` fails if there is a warning.

No warning does not mean that a script is right. `quartile check` compares it with the data, and your own `test` blocks with what
you expect.

## What changed between two files

`quartile diff` compares two versions of a file, such as last week's export and today's:

```
$ quartile diff old.csv new.csv
old.csv → new.csv
3 → 3 rows, 4 → 5 columns

Columns:
  `fax` is now `phone`
  added `note`: str?

Rows, matched by `id`:
  1 added, 1 removed, 1 changed, 1 the same

Changed: `price` in 1
  id  column  old  new
  ────────────────────
  2   price   5.0  5.5
```

The added and removed rows follow. Rows belong together if they have the same value in a column that never repeats one, or in two
such columns together. Quartile looks for them and says what it took; `--by id` or `--by city,day` names others. Without any,
whole rows are compared. Their order does not matter.

Both files can be of any format, also a different one, and at a web address. For a sheet or a table of a database, add its
name: `quartile diff old.xlsx new.xlsx March`. The program ends with 0 if nothing is
different, with 1 if something is, and with 2 if it cannot tell, so a script or CI can use the answer.

## From Python and other programs

The [Python package](../python/README.md) runs a script on pandas, Polars or pyarrow tables and gives a table back.
Other programs can do the same on the command line:

```sh
quartile run report.qtl --let orders=/data/orders.parquet --result out.parquet
```

`--let` gives the script a table under that name, and `--result` saves the table of the pipeline at its end.

An editor can ask what fits at a place in a script: `quartile complete report.qtl` reads the script up to the cursor from the
standard input, and prints the steps, functions and columns that can stand there as JSON. The
[VS Code extension](../editors/vscode) uses it.

## Notebooks

```sh
pip install jupyterlab      # if you do not have Jupyter yet
quartile jupyter            # adds Quartile to it
jupyter lab
```

Then choose Quartile for a new notebook. No Python runs behind it: the cells go to Quartile itself.

![A notebook with a table, a chart and the columns that can come next](jupyter.png)

- A cell knows the variables, tables and functions of the cells that ran before it. Every cell is checked against the real
  data before it runs, like a script.
- If a cell ends with a value or a table, it is shown. Charts without `to` appear below the cell.
- A cell that fails changes nothing: all variables are as they were before it.
- `let` can use a name again, also with another type, and a function can be written anew. Earlier functions use the new
  one from then on.
- Tests in a cell run right away.
- <kbd>Tab</kbd> suggests steps, functions and the columns at that place. <kbd>Shift</kbd> + <kbd>Tab</kbd> on a name says what it is.
- The stop button ends a cell, at the latest after the step it is at.

Files are looked for next to the notebook. After moving the program of Quartile, run `quartile jupyter` again;
`jupyter kernelspec remove quartile` takes it out of Jupyter.

## Programs that run without Quartile

```sh
quartile build report.qtl --out report
```

makes one file, about 28 MB, that runs on a computer with the same system and without Quartile. It holds the script,
the files it imports from and the compiler. Data files are not inside: the program looks for them next to itself, and checks them when it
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

## Where a number comes from

```sh
quartile explain report.qtl           # everything that the script shows and saves
quartile explain report.qtl income    # the whole way of one column or variable
```

The second one lists the columns of the files that the values come from, and every step on the way, with its line:

```
income: float, show on line 9
  from  "orders.csv": price, amount
        "rates.csv": rate
  line 3  where status == "paid"
  line 4  join rates on currency
  line 5  derive income = price * amount * rate
  line 7  group city: income = sum(income)
  line 8  sort -income
```

It follows a column through new names, joins, other variables and steps of your own. Columns that only decide which rows stay, such as `status` here,
are in the steps, not in the list at the top. The files are read to check the script, but nothing runs; with `--schema` they are not
even needed.

## Seeing what happened

`quartile run file.qtl --trace` prints, for every step, how many rows were kept and how long it took.

`quartile profile file.qtl` runs the script and then shows where its time and memory went, here for 5 million rows:

```
                                                     time        memory
before the first step
  loaded the data and checked the script         141.6 ms   9 %  120 MB
  compiled to machine code                         3.4 ms   0 %  < 1 MB
pipeline on line 2
  computed columns                                 0.0 ms   0 %  < 1 MB
  group: 5000000 rows became 100000               41.0 ms   3 %   22 MB
  sort                                             1.5 ms   0 %  < 1 MB
  take: kept 3 of 100000 rows                      0.0 ms   0 %  < 1 MB
  show                                             0.1 ms   0 %  < 1 MB
pipeline on line 5, 3 times
  where id > i * 1000: kept 4997999 of 5000000 rows
  compute: used 4997999 rows                      21.3 ms   1 %  < 1 MB
pipeline on line 7
  where x > 0.5: kept 2499547 of 5000000 rows     25.2 ms   2 %   80 MB
  save "large.csv"                              1195.7 ms  74 %  249 MB
...
Most time, 74 %, went to: save "large.csv" (pipeline on line 7)
```

- Steps without a time of their own are done together with the next one that has one. So are the first steps on a file larger
  than memory, which also hold the time for reading it.
- Memory is what a step asked for at its most, on top of what was there when it began. The last line has the most that
  was in use at any moment.
- A pipeline that runs several times, such as in a loop, shows the sum of the times.

`QUARTILE_THREADS=1` turns off the use of several cores. The results are the same with any number of them, to the last digit.
