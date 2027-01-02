# Quartile for pandas users

Every example uses this table, and every Quartile example here is run by the tests.

```quartile
let orders = load "orders.csv"
```

```python
orders = pd.read_csv("orders.csv")
```

## What is different

- **The data is checked first.** A misspelled column, or text where a number is needed, stops the script before
  anything runs. In pandas you find out when that line is reached.
- **Missing values are never skipped silently.** `orders["discount"].mean()` ignores missing values. In Quartile
  `mean(discount)` does not compile until you say what they mean: `drop missing discount` or `discount ?? 0.0`.
- **There is no index**, so there is no `reset_index`, and rows never line up by a label you forgot about.
- **Steps give new tables.** Nothing is changed in place, so there is no `copy()`.
- **Your own functions are fast.** They become machine code together with the pipeline, so there is no reason to avoid
  row-by-row code, and no difference between `apply` and vectorized code.

You do not have to move everything at once: [the Python package](../python/README.md) runs Quartile on a `DataFrame` and
gives one back.

Many files with the same columns are one table right away:

```python
orders = pd.concat([pd.read_csv(f) for f in sorted(glob.glob("orders*.csv"))], ignore_index=True)
```

```quartile
load "orders*.csv" |> show
```

## Look at a table

```python
orders.head(3)
orders.describe()
```

```quartile
orders |> take 3 |> show
orders |> describe |> show
```

`quartile inspect orders.csv` describes a whole file, and lists what looks wrong in it.

## Choose rows and columns

```python
orders[(orders["price"] > 5) & (orders["city"] == "Lima")]
orders[["city", "price"]]
orders.drop(columns=["order"])
orders.rename(columns={"product": "item"})
```

```quartile
orders |> where price > 5 and city == "Lima" |> show
orders |> select city, price |> show
orders |> drop order |> show
orders |> rename item = product |> show
```

`orders.drop_duplicates()` is `orders |> distinct`, and `drop_duplicates("city")` is `orders |> distinct city`.

Where pandas uses `isin`, use `in` (or `not in` to exclude values):

```quartile
orders |> where city in ["Lima", "Osaka"] |> show
orders |> where city not in ["Lima", "Osaka"] |> show
```

## Add columns

```python
orders["paid"] = orders["price"] * orders["quantity"]
orders["size"] = np.where(orders["quantity"] > 5, "large", "small")
```

```quartile
orders
    |> derive paid = price * quantity, size = if quantity > 5 { "large" } else { "small" }
    |> show
```

What would be `apply` with a function of your own:

```python
def total(row):
    if row["quantity"] >= 10:
        return row["price"] * row["quantity"] * 0.9
    return row["price"] * row["quantity"]

orders["total"] = orders.apply(total, axis=1)
```

```quartile
fn total(price: float, quantity: int) -> float {
    let full = price * quantity
    if quantity >= 10 { full * 0.9 } else { full }
}

orders |> derive total = total(price, quantity) |> show
```

## Dates and times

```python
visits["came"] = pd.to_datetime(visits["came"])
visits["hour"] = visits["came"].dt.hour
visits["day"] = visits["came"].dt.date
visits["next"] = visits["came"] + pd.DateOffset(months=1)
(visits["left"] - visits["came"]).dt.total_seconds() / 60
```

A file with such a column gives times without asking. Here they are written down:

```quartile
let visits = table { came = [@2026-03-01 08:15, @2026-03-01 17:40], left = [@2026-03-01 09:00, @2026-03-01 18:05] }
visits |> derive hour = hour(came), day = to_date(came), next = add_months(came, 1) |> show
visits |> derive minutes = minutes_between(came, left) |> show
```

`tz_localize` and `tz_convert` are `to_utc(at, "Europe/Berlin")` and `to_zone(at, "Europe/Berlin")`; a time does not remember its zone.
`asfreq` and `reindex` for days without a row are `complete day every day by city`. In `read_csv`, `decimal=","` with `thousands="."` is
`load "a.csv" with price: float "1.234,5"`, `dayfirst=True` is `with day: date "day/month/year"`, and `encoding="cp1254"` is
`load "a.csv" encoding "windows-1254"`.

## Missing values

```python
orders["discount"].fillna(0)
orders.dropna(subset=["discount"])
orders.dropna()
orders[orders["discount"].isna()]
orders["discount"].mean()
```

```quartile
orders |> derive discount = discount ?? 0.0 |> show
orders |> drop missing discount |> show
orders |> drop missing |> show
orders |> where discount is missing |> show
print(orders |> drop missing discount |> compute mean(discount))
```

## Group

```python
(orders.groupby("city")
    .agg(orders=("order", "size"), income=("price", "sum"), products=("product", "nunique"))
    .reset_index())
orders["city"].value_counts()

by_city = orders.groupby("city")
by_city["price"].sum() / by_city["quantity"].sum()
```

```quartile
orders
    |> group city { orders = count(), income = sum(price), products = distinct(product) }
    |> show
orders |> group city { n = count() } |> sort -n |> show
orders |> group city { each = sum(price) / sum(quantity) } |> show
```

Groups come in the order in which they first appear; add `sort city` for the order pandas uses.

## Look at other rows

```python
by_city = orders.sort_values("order").groupby("city")["price"]
orders["so_far"] = by_city.cumsum()
orders["before"] = by_city.shift(1)
orders["change"] = by_city.diff()
orders["average"] = by_city.rolling(2).mean().reset_index(level=0, drop=True)
orders["place"] = by_city.rank(method="min", ascending=False)
orders["share"] = orders["price"] / by_city.transform("sum")
```

```quartile
orders
    |> sort order
    |> window city {
        so_far = running_sum(price)
        before = previous(price)
        change = change(price)
        average = moving_mean(price, 2)
        place = rank(-price)
        all = sum(price)
    }
    |> derive share = price / all
    |> show
```

## Pivot tables

```python
orders.pivot_table(index="city", columns="product", values="price", aggfunc="sum").reset_index()
orders.melt(id_vars=["order", "city"], value_vars=["price", "discount"], var_name="what", value_name="value")
```

```quartile
orders |> pivot city by product { sum(price) } |> show
orders |> select order, city, price, discount |> unpivot price, discount to what, value |> show
```

`melt` puts all rows of the first column before those of the second; `unpivot` keeps the values of a row together.

## Sort

```python
orders.sort_values(["city", "price"], ascending=[True, False]).head(5)
```

```quartile
orders |> sort city, -price |> take 5 |> show
```

## Reuse steps

```python
def best(df, n):
    return df.sort_values("price", ascending=False).head(n)

orders.pipe(best, 3)
```

```quartile
fn best(t: table, n: int) -> table {
    t |> sort -price |> take n
}

orders |> best(3) |> show
```

## Join

```python
orders.merge(cities, on="city")
orders.merge(cities, on="city", how="left")
```

```quartile
let cities = load "cities.csv"
orders |> join cities on city |> show
orders |> left_join cities on city |> show
```

After a `left_join` the new columns may be missing, and the compiler knows it.

```python
orders.merge(cities, on="city", how="left", validate="many_to_one")
assert orders["price"].gt(0).all()
```

```quartile
let cities = load "cities.csv"
orders |> left_join cities on city expect one |> expect price > 0 |> show
```

`expect one` also stops a `join` if a row finds no match. `expect many to one`, `one to many` and `one to one` do just what
`validate` does, but look only at keys that match.

```python
pd.merge_asof(orders.sort_values("day"), rates.sort_values("day"), on="day", by="currency")
```

```quartile
let rates = load "rates.csv"
orders |> left_join rates on currency, latest day |> show
```

Nothing has to be sorted first, and the orders keep their order.

## Statistics

```python
orders[["price", "quantity"]].corr()
smf.ols("price ~ quantity", orders).fit().summary()
```

```quartile
orders |> correlate price, quantity |> show
orders |> regress price on quantity |> show
orders |> compare price by product |> show
```

The last one is `scipy.stats.ttest_ind(..., equal_var=False)`.

## Charts

```python
orders.groupby("city")["price"].sum().plot.barh()
orders["price"].plot.hist()
orders.plot.scatter(x="quantity", y="price")
```

```quartile
orders |> group city { income = sum(price) } |> bars income by city
orders |> histogram price
orders |> plot price by quantity to "price.svg"
```

## Save

```python
orders.to_csv("out.csv", index=False)
orders.to_parquet("out.parquet")
orders.to_excel("out.xlsx", index=False)
orders.to_json("out.json", orient="records")
```

```quartile
orders |> save "out.csv"
orders |> save "out.parquet"
orders |> save "out.xlsx"
orders |> save "out.json"
```

## When to stay with pandas

Quartile has only simple charts, and scripts cannot use Python libraries. If your work needs those, pandas or Polars is
the better tool today. If you miss one of them, [tell us](https://github.com/yigit-art/quartile/issues).
