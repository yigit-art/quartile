# What the errors mean

Every error starts with a name, such as `error[missing-value]`. This page says what each one means, with a script that
causes it and one that works. `quartile why missing-value` shows the same in the terminal.

Most errors come before a script runs. Those that only the values can show, such as a division by zero, stop it while it runs,
and then no file is half written.

## syntax

The script is not written the way the language expects at the place with `^`. Often something before it is missing, such as a
quote, a comma or `|>`.

```
print("hello)
```

```
print("hello")
```

## unknown-name

Nothing has this name here: no column, variable, function, step, table, unit, time zone or encoding. The help names what comes
closest. A column is also gone after `select`, `drop`, `group` or `summarize` left it out.

```
table { price = [3, 5] } |> where prise > 4 |> show
```

```
table { price = [3, 5] } |> where price > 4 |> show
```

## name-taken

A name would mean two things: a column that is there already, one that is listed twice, a variable with the name of a
column, or a word that the language keeps for itself.

```
let price = 4
table { price = [3, 5] } |> where price > price |> show
```

```
let least = 4
table { price = [3, 5] } |> where price > least |> show
```

## missing-value

Some values may be missing, and the result would depend on them without anybody noticing. Say what should happen: give a value to
use instead with `??`, leave the rows out with `drop missing`, or ask with `is missing`.

```
table { price = [3.0, missing] } |> derive half = price / 2.0 |> show
```

```
table { price = [3.0, missing] } |> derive half = (price ?? 0.0) / 2.0 |> show
```

## wrong-type

A value has another type than what it is used for, such as a text in a calculation or a comparison of a date with a number. The
functions `to_int`, `to_float`, `to_date` and `str` turn one into another.

```
table { size = ["3", "5"] } |> derive more = size * 2 |> show
```

```
table { size = ["3", "5"] } |> derive more = (to_int(size) ?? 0) * 2 |> show
```

## wrong-unit

Two numbers with different units are added, subtracted or compared, or a unit cannot become another one. `as` turns units of
the same kind into each other. Money needs a rate that you give.

```
let trip = 3 as mile
print(trip > 4 as km)
```

```
let trip = 3 as mile
print(trip as km > 4 as km)
```

## wrong-place

What is written exists, but not here: an aggregate in `where`, a whole table inside a step, or a step after a chart.

```
table { price = [3, 5] } |> where price > mean(price) |> show
```

```
let prices = table { price = [3, 5] }
let usual = prices |> compute mean(price)
prices |> where price > usual |> show
```

## wrong-arguments

A function, an aggregate or a step gets too few values, too many, or ones it has no use for. `quartile functions` lists what
each one takes.

```
print(round(2.345, 2, 1))
```

```
print(round(2.345, 2))
```

## not-changeable

A variable made with `let` keeps its value. `let mut` makes one that can change.

```
let total = 0
total = total + 1
print(total)
```

```
let mut total = 0
total = total + 1
print(total)
```

## never-used

A pipeline makes a table, but nothing is done with it.

```
let prices = table { price = [3, 5] }
prices |> where price > 4
print("done")
```

```
let prices = table { price = [3, 5] }
prices |> where price > 4 |> show
print("done")
```

## uneven-groups

Decimal numbers that look equal can differ in their last digit, so they do not say safely which rows belong together. Round them, or
use whole numbers, texts or dates.

```
table { size = [0.3, 0.3] } |> group size { n = count() } |> show
```

```
table { size = [0.3, 0.3] } |> derive tenths = round(size * 10.0) |> group tenths { n = count() } |> show
```

## unclear-form

A number or a date can be read in several ways, or the example for it does not say how. Give an example that can only mean
one thing.

```
load "orders.csv" with price: float "1,234" |> show
```

```
load "orders.csv" with price: float "1,234.5" |> show
```

## not-known-yet

The columns of a table have to be known before the script runs, but here they depend on the values. List the values.

```
let sales = table { city = ["Lima", "Oslo"], day = ["Mo", "Tu"], n = [3, 5] }
sales |> derive short = day |> pivot city by short { sum(n) } |> show
```

```
let sales = table { city = ["Lima", "Oslo"], day = ["Mo", "Tu"], n = [3, 5] }
sales |> derive short = day |> pivot city by short in ["Mo", "Tu"] { sum(n) } |> show
```

## pattern

A regular expression for `matches`, `extract` or `replace_matches` has a mistake.

```
print(matches("order 12", r"(\d+"))
```

```
print(matches("order 12", r"(\d+)"))
```

## file

A file, a web address or a database cannot be read or written. The message says why.

```
load "order.csv" |> show
```

```
load "orders.csv" |> show
```

## wrong-data

A cell is not what the script says about its column. Nothing was changed or left out. Correct the file, or read the column
as text and decide there.

```
load "orders.csv" with city: int |> show
```

```
load "orders.csv" with city: str |> show
```

## broken-rule

The data is not as `expect` says. `else save "wrong.csv"` after the rules keeps the rows that break them.

```
table { price = [3, -5] } |> expect price > 0 |> show
```

```
table { price = [3, 5] } |> expect price > 0 |> show
```

## too-few-rows

A step got no rows, or not enough for a result. Often a filter before it left out too much.

```
print(table { price = [3, 5] } |> where price > 9 |> compute mean(price))
```

```
print(table { price = [3, 5] } |> where price > 4 |> compute mean(price))
```

## too-large

A whole number does not fit in 64 bits any more, or a date left the years 1 to 9999. Quartile never goes on with a wrong number. Calculate
with a `float` if the last digits do not matter.

```
let mut big = 9000000000000000000
big = big + big
print(big)
```

```
let mut big = 9000000000000000000.0
big = big + big
print(big)
```

## zero-division

A whole number is divided by zero.

```
let mut parts = 1
parts = parts - 1
print(10 // parts)
```

```
let mut parts = 1
parts = parts - 1
print(if parts == 0 { 0 } else { 10 // parts })
```

## no-answer

A calculation has no answer, such as the square root of a negative number, and something needs one.

```
print(round(sqrt(-1.0)))
```

```
print(round(sqrt(1.0)))
```

## recursion

Functions call themselves or each other without an end, or too many levels deep.

```
fn down(n: int) -> int { down(n - 1) }
print(down(3))
```

```
fn down(n: int) -> int { if n < 1 { 0 } else { down(n - 1) } }
print(down(3))
```

## memory

A step needs more memory than there is. Use `where` and `select` before it to give it fewer rows and columns. The guide says
[which steps](guide.md#files-larger-than-memory) need all rows at once. There is no example here, as it depends on the computer.
