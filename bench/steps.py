"""Times single steps on 5 million rows in Quartile, Polars, DuckDB and pandas, without loading the data.

    cargo build --release && python bench/steps.py [ROUNDS]

The times are medians. All must give the same results.
"""
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

import duckdb
import numpy as np
import pandas as pd
import polars as pl

HERE = Path(__file__).parent
DATA = HERE / "data" / "steps"
N = 5_000_000
c = pl.col

# name, Quartile, Polars, pandas, DuckDB. Sorting in DuckDB makes a whole sorted table, as the others do.
STEPS = [
    ("filter and calculate",
     "table_t |> where price > 100 and quantity < 10 |> compute sum(price * quantity)",
     lambda t, s, b, r: t.filter((c.price > 100) & (c.quantity < 10)).select((c.price * c.quantity).sum()),
     lambda t, s, b, r: (lambda q: (q.price * q.quantity).sum())(t[(t.price > 100) & (t.quantity < 10)]),
     "select sum(price * quantity) from t where price > 100 and quantity < 10"),
    ("group, 100 thousand groups",
     "table_t |> group customer { s = sum(price), m = mean(quantity) } |> compute max(s + m)",
     lambda t, s, b, r: t.group_by("customer").agg(s=c.price.sum(), m=c.quantity.mean()).select((c.s + c.m).max()),
     lambda t, s, b, r: (lambda g: (g.s + g.m).max())(t.groupby("customer").agg(s=("price", "sum"), m=("quantity", "mean"))),
     "select max(s + m) from (select sum(price) s, avg(quantity) m from t group by customer)"),
    ("group by two columns, 3 million groups",
     "table_t |> group country, customer { s = sum(price) } |> compute max(s)",
     lambda t, s, b, r: t.group_by("country", "customer").agg(s=c.price.sum()).select(c.s.max()),
     lambda t, s, b, r: t.groupby(["country", "customer"]).price.sum().max(),
     "select max(s) from (select sum(price) s from t group by country, customer)"),
    ("group by text, 1 million groups",
     "table_t |> group code { n = count() } |> compute max(n)",
     lambda t, s, b, r: t.group_by("code").agg(n=pl.len()).select(c.n.max()),
     lambda t, s, b, r: t.groupby("code").size().max(),
     "select max(n) from (select count(*) n from t group by code)"),
    ("median of 50 groups",
     "table_t |> group country { m = median(price) } |> compute sum(m)",
     lambda t, s, b, r: t.group_by("country").agg(m=c.price.median()).select(c.m.sum()),
     lambda t, s, b, r: t.groupby("country").price.median().sum(),
     "select sum(m) from (select median(price) m from t group by country)"),
    ("distinct values in 50 groups",
     "table_t |> group country { d = distinct(customer) } |> compute sum(d)",
     lambda t, s, b, r: t.group_by("country").agg(d=c.customer.n_unique()).select(c.d.sum()),
     lambda t, s, b, r: t.groupby("country").customer.nunique().sum(),
     "select sum(d) from (select count(distinct customer) d from t group by country)"),
    ("sort by a number",
     "table_t |> sort price, id |> derive first = id |> compute max(first - price)",
     lambda t, s, b, r: t.collect().sort("price", "id").select((c.id - c.price).max()).lazy(),
     lambda t, s, b, r: (lambda q: (q.id - q.price).max())(t.sort_values(["price", "id"])),
     "SORT price, id"),
    ("sort by text and number",
     "table_t |> sort country, -price |> compute max(id - price)",
     lambda t, s, b, r: t.collect().sort("country", "price", descending=[False, True]).select((c.id - c.price).max()).lazy(),
     lambda t, s, b, r: (lambda q: (q.id - q.price).max())(t.sort_values(["country", "price"], ascending=[True, False])),
     "SORT country, price desc"),
    ("the 100 highest",
     "table_t |> sort -price, id |> take 100 |> compute sum(id)",
     lambda t, s, b, r: t.sort("price", "id", descending=[True, False]).head(100).select(c.id.sum()),
     lambda t, s, b, r: t.sort_values(["price", "id"], ascending=[False, True]).head(100).id.sum(),
     "select sum(id) from (select id from t order by price desc, id limit 100)"),
    ("join with 100 thousand rows",
     "table_t |> join table_s on customer |> compute sum(rate)",
     lambda t, s, b, r: t.join(s, on="customer").select(c.rate.sum()),
     lambda t, s, b, r: t.merge(s, on="customer").rate.sum(),
     "select sum(rate) from t join s using (customer)"),
    ("join with 5 million rows",
     "table_t |> join table_b on id |> compute sum(weight)",
     lambda t, s, b, r: t.join(b, on="id").select(c.weight.sum()),
     lambda t, s, b, r: t.merge(b, on="id").weight.sum(),
     "select sum(weight) from t join b using (id)"),
    ("latest of 1 million earlier rows",
     "table_t |> join table_r on customer, latest id |> compute sum(rate)",
     lambda t, s, b, r: t.sort("id").join_asof(r.sort("id"), on="id", by="customer").select(c.rate.sum()),
     lambda t, s, b, r: pd.merge_asof(t.sort_values("id"), r.sort_values("id"), on="id", by="customer").rate.sum(),
     "select sum(rate) from t asof join r on t.customer = r.customer and t.id >= r.id"),
    ("change and search text",
     'table_t |> where contains(upper(name), "GREEN") |> compute count()',
     lambda t, s, b, r: t.filter(c.name.str.to_uppercase().str.contains("GREEN", literal=True)).select(pl.len()),
     lambda t, s, b, r: t.name.str.upper().str.contains("GREEN", regex=False).sum(),
     "select count(*) from t where contains(upper(name), 'GREEN')"),
    ("running total in 50 groups",
     "table_t |> window country { x = running_sum(price) } |> compute sum(x)",
     lambda t, s, b, r: t.select(c.price.cum_sum().over("country").sum()),
     lambda t, s, b, r: t.groupby("country").price.cumsum().sum(),
     "select sum(x) from (select sum(price) over (partition by country order by rowid rows unbounded preceding) x from t)"),
    ("moving average, 100 thousand groups",
     "table_t |> window customer { x = moving_mean(price, 7) } |> compute sum(x ?? 0.0)",
     lambda t, s, b, r: t.select(c.price.rolling_mean(7).over("customer").sum()),
     lambda t, s, b, r: t.groupby("customer").price.rolling(7).mean().sum(),
     "select sum(if(n = 7, x, 0)) from (select avg(price) over w x, count(*) over w n from t window w as (partition by customer order by rowid rows 6 preceding))"),
    ("rank in 50 groups",
     "table_t |> window country { x = rank(price) } |> compute sum(x)",
     lambda t, s, b, r: t.select(c.price.rank("min").over("country").cast(pl.Int64).sum()),
     lambda t, s, b, r: t.groupby("country").price.rank("min").sum(),
     "select sum(x) from (select rank() over (partition by country order by price) x from t)"),
    ("previous value, 100 thousand groups",
     "table_t |> window customer { x = previous(price) } |> compute sum(x ?? 0.0)",
     lambda t, s, b, r: t.select(c.price.shift(1).over("customer").sum()),
     lambda t, s, b, r: t.groupby("customer").price.shift(1).sum(),
     "select sum(x) from (select lag(price) over (partition by customer order by rowid) x from t)"),
    ("pivot, 50 rows and 19 columns",
     "table_t |> pivot country by quantity { sum(price) } |> compute max(`7` ?? 0.0)",
     lambda t, s, b, r: t.collect().pivot("quantity", index="country", values="price", aggregate_function="sum").lazy().select(c("7").max()),
     lambda t, s, b, r: t.pivot_table(index="country", columns="quantity", values="price", aggfunc="sum")[7].max(),
     "select max(\"7\") from (pivot t on quantity using sum(price) group by country)"),
]


def make():
    DATA.mkdir(parents=True, exist_ok=True)
    r = np.random.default_rng(2)
    names = np.array([f"{a} {b} item" for a in ["red", "blue", "dark green", "old", "new"]
                      for b in ["chair", "table", "lamp", "sofa", "desk", "shelf", "bed", "rug"]])
    # Identifiers with gaps, so that they cannot be used as places.
    ids = r.permutation(N) * 1009
    pd.DataFrame({
        "id": ids, "customer": r.integers(0, 100_000, N),
        "country": r.choice([f"country{i}" for i in range(50)], N),
        "price": r.uniform(1, 500, N).round(2), "quantity": r.integers(1, 20, N),
        "name": r.choice(names, N), "code": np.char.add("c", r.integers(0, 1_000_000, N).astype(str)),
    }).to_parquet(DATA / "t.parquet", index=False)
    pd.DataFrame({"customer": np.arange(100_000), "rate": r.uniform(0, 1, 100_000)}).to_parquet(DATA / "s.parquet", index=False)
    pd.DataFrame({"id": r.permutation(ids), "weight": r.uniform(0, 1, N)}).to_parquet(DATA / "b.parquet", index=False)
    r = np.random.default_rng(3)
    pd.DataFrame({"customer": r.integers(0, 100_000, 1_000_000), "id": r.integers(0, N * 1009, 1_000_000),
                  "rate": r.uniform(0, 1, 1_000_000)}).to_parquet(DATA / "r.parquet", index=False)


def quartile():
    lines = [f'let table_{x} = load "{x}.parquet"' for x in "tsbr"] + [f"print({s[1]})" for s in STEPS]
    (DATA / "steps.qtl").write_text("\n".join(lines))
    run = subprocess.run([HERE.parent / "target/release/quartile", "run", DATA / "steps.qtl", "--trace"],
                         check=True, capture_output=True, text=True)
    pipelines = run.stderr.split("pipeline on line")[1:]
    times = [sum(float(ms) for ms in re.findall(r"\(([\d.]+) ms\)", p)) for p in pipelines]
    return times, [float(v) for v in run.stdout.split()]


if not (DATA / "r.parquet").exists():
    make()
def duck(rounds):
    db = duckdb.connect()
    for x in "tsbr":
        db.execute(f"create table {x} as from '{DATA}/{x}.parquet'")
    times, values = [], []
    for step in STEPS:
        took = []
        for _ in range(rounds):
            db.execute("drop table if exists sorted")
            start = time.perf_counter()
            if step[4].startswith("SORT "):
                db.execute(f"create table sorted as from t order by {step[4][5:]}")
                value = db.execute("select max(id - price) from sorted").fetchall()[0][0]
            else:
                value = db.execute(step[4]).fetchall()[0][0]
            took.append((time.perf_counter() - start) * 1000)
        times.append(statistics.median(took))
        values.append(float(value))
    return times, values


rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 5
runs = [quartile() for _ in range(rounds)]
results = {"Quartile": ([statistics.median(r[0][i] for r in runs) for i in range(len(STEPS))], runs[0][1])}
for name, at, rounds_here, read in [("Polars", 2, rounds, pl.read_parquet), ("pandas", 3, 1, pd.read_parquet)]:
    tables = [read(DATA / f"{x}.parquet") for x in "tsbr"]
    if name == "Polars":
        tables = [t.lazy() for t in tables]
    times, values = [], []
    for step in STEPS:
        took = []
        for _ in range(rounds_here):
            start = time.perf_counter()
            value = step[at](*tables)
            if name == "Polars":
                value = value.collect().item()
            took.append((time.perf_counter() - start) * 1000)
        times.append(statistics.median(took))
        values.append(float(value))
    results[name] = (times, values)
results["DuckDB"] = duck(rounds)
print(f"{'':40}{'Quartile':>10}{'Polars':>10}{'pandas':>10}{'DuckDB':>10}   (ms)")
for i, step in enumerate(STEPS):
    print(f"{step[0]:40}" + "".join(f"{results[t][0][i]:10.0f}" for t in results))
    values = [results[t][1][i] for t in results]
    assert np.allclose(values, values[0], rtol=1e-9), (step[0], values)
print("all results agree")
