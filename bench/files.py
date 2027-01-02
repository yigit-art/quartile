"""Times whole jobs, from file to result, on small, medium and large tables in Quartile, Polars, DuckDB and pandas.

    cargo build --release && python bench/files.py [ROWS...] [only=WORD]

For Quartile this is the whole program with its start, for the others only the work: Python and the
libraries are already loaded. The times are medians of five runs, for pandas and large tables fewer.
"""
import statistics
import subprocess
import sys
import time
from pathlib import Path

import duckdb
import numpy as np
import pandas as pd
import polars as pl
import pyarrow.parquet as pq

HERE = Path(__file__).parent
DATA = HERE / "data" / "files"
OUT = DATA / "out"
c = pl.col
Q = [0.1, 0.5, 0.9]

# name, Quartile, Polars, DuckDB, pandas. `{d}` is the folder with the data.
JOBS = [
    ("group a Parquet file",
     'load "t.parquet" |> where quantity > 3 |> group country { s = sum(price) } |> compute max(s)',
     lambda d: pl.scan_parquet(d / "t.parquet").filter(c.quantity > 3).group_by("country").agg(s=c.price.sum()).select(c.s.max()).collect().item(),
     "select max(s) from (select sum(price) s from '{d}/t.parquet' where quantity > 3 group by country)",
     lambda d: pd.read_parquet(d / "t.parquet", columns=["quantity", "country", "price"]).query("quantity > 3").groupby("country").price.sum().max()),
    ("filter by text in a Parquet file",
     'load "t.parquet" |> where contains(comment, "99") |> compute sum(quantity)',
     lambda d: pl.scan_parquet(d / "t.parquet").filter(c.comment.str.contains("99", literal=True)).select(c.quantity.sum()).collect().item(),
     "select sum(quantity) from '{d}/t.parquet' where contains(comment, '99')",
     lambda d: (lambda t: t[t.comment.str.contains("99", regex=False)].quantity.sum())(pd.read_parquet(d / "t.parquet", columns=["comment", "quantity"]))),
    ("group a CSV file",
     'load "t.csv" |> where quantity > 3 |> group country { s = sum(price) } |> compute max(s)',
     lambda d: pl.scan_csv(d / "t.csv").filter(c.quantity > 3).group_by("country").agg(s=c.price.sum()).select(c.s.max()).collect().item(),
     "select max(s) from (select sum(price) s from '{d}/t.csv' where quantity > 3 group by country)",
     lambda d: pd.read_csv(d / "t.csv", usecols=["quantity", "country", "price"]).query("quantity > 3").groupby("country").price.sum().max()),
    ("read decimal commas",
     'load "comma.tsv" with price: float "1.234,5" |> compute sum(price)',
     lambda d: pl.scan_csv(d / "comma.tsv", separator="\t", decimal_comma=True).select(c.price.sum()).collect().item(),
     "select sum(price) from read_csv('{d}/comma.tsv', decimal_separator = ',', delim = '\t')",
     lambda d: pd.read_csv(d / "comma.tsv", sep="\t", decimal=",", usecols=["price"]).price.sum()),
    ("describe four columns",
     'load "t.parquet" |> select quantity, price, customer, weight |> describe |> compute sum(mean ?? 0.0)',
     lambda d: pl.read_parquet(d / "t.parquet", columns=["quantity", "price", "customer", "weight"]).describe().filter(c.statistic == "mean").select(pl.sum_horizontal(c.quantity, c.price, c.customer, c.weight)).item(),
     "select sum(avg::double) from (summarize select quantity, price, customer, weight from '{d}/t.parquet')",
     lambda d: pd.read_parquet(d / "t.parquet", columns=["quantity", "price", "customer", "weight"]).describe().loc["mean"].sum()),
    ("three quantiles of a column",
     'load "t.parquet" |> summarize { a = quantile(price, 0.1), b = quantile(price, 0.5), e = quantile(price, 0.9) } |> compute sum(a + b + e)',
     lambda d: pl.scan_parquet(d / "t.parquet").select(pl.sum_horizontal(c.price.quantile(q, "linear") for q in Q)).collect().item(),
     "select list_sum(quantile_cont(price, [0.1, 0.5, 0.9])) from '{d}/t.parquet'",
     lambda d: pd.read_parquet(d / "t.parquet", columns=["price"]).price.quantile(Q).sum()),
    ("find a pattern",
     'load "t.parquet" |> where matches(comment, r"no [0-9]+7$") |> compute sum(quantity)',
     lambda d: pl.scan_parquet(d / "t.parquet").filter(c.comment.str.contains(r"no [0-9]+7$")).select(c.quantity.sum()).collect().item(),
     "select sum(quantity) from '{d}/t.parquet' where regexp_matches(comment, 'no [0-9]+7$')",
     lambda d: (lambda t: t[t.comment.str.contains(r"no [0-9]+7$")].quantity.sum())(pd.read_parquet(d / "t.parquet", columns=["comment", "quantity"]))),
    ("take a number out of text",
     'load "t.parquet" |> derive n = to_int(extract(comment, r"no ([0-9]+)") ?? "") ?? 0 |> compute sum(n)',
     lambda d: pl.scan_parquet(d / "t.parquet").select(c.comment.str.extract(r"no ([0-9]+)").cast(pl.Int64).sum()).collect().item(),
     "select sum(regexp_extract(comment, 'no ([0-9]+)', 1)::bigint)::bigint from '{d}/t.parquet'",
     lambda d: pd.read_parquet(d / "t.parquet", columns=["comment"]).comment.str.extract(r"no ([0-9]+)")[0].astype("int64").sum()),
    ("sort and save as Parquet",
     'load "t.parquet" |> sort price, id |> save "out/q.parquet"',
     lambda d: pl.read_parquet(d / "t.parquet").sort("price", "id").write_parquet(d / "out/p.parquet"),
     "copy (from '{d}/t.parquet' order by price, id) to '{d}/out/d.parquet'",
     lambda d: pd.read_parquet(d / "t.parquet").sort_values(["price", "id"]).to_parquet(d / "out/n.parquet", index=False)),
    ("save as CSV",
     'load "t.parquet" |> save "out/q.csv"',
     lambda d: pl.read_parquet(d / "t.parquet").write_csv(d / "out/p.csv"),
     "copy (from '{d}/t.parquet') to '{d}/out/d.csv'",
     lambda d: pd.read_parquet(d / "t.parquet").to_csv(d / "out/n.csv", index=False)),
    ("CSV to Parquet",
     'load "t.csv" |> save "out/c.parquet"',
     lambda d: pl.read_csv(d / "t.csv").write_parquet(d / "out/cp.parquet"),
     "copy (from '{d}/t.csv') to '{d}/out/cd.parquet'",
     lambda d: pd.read_csv(d / "t.csv").to_parquet(d / "out/cn.parquet", index=False)),
]


def make(folder, n):
    (folder / "out").mkdir(parents=True, exist_ok=True)
    r = np.random.default_rng(4)
    words = np.array(["fast delivery", "late", "gift, please wrap", "call first", "for the office"])
    t = pl.DataFrame({
        "id": r.permutation(n), "customer": r.integers(0, max(n // 50, 2), n),
        "country": r.choice([f"country{i}" for i in range(50)], n),
        "price": r.uniform(1, 5000, n).round(2), "quantity": r.integers(1, 20, n), "weight": r.normal(20, 4, n),
    }).with_columns(comment=pl.Series(r.choice(words, n)) + pl.lit(" no ") + pl.Series(r.integers(0, 10**7, n)).cast(pl.String))
    t.write_csv(folder / "t.csv")
    t.select("id", "country", "price").write_csv(folder / "comma.tsv", separator="\t", decimal_comma=True)
    pq.write_table(t.to_arrow(), folder / "t.parquet")


def timed(work, rounds):
    took = []
    for _ in range(rounds):
        start = time.perf_counter()
        value = work()
        took.append((time.perf_counter() - start) * 1000)
    return statistics.median(took), value


def quartile(d, script):
    (d / "job.qtl").write_text(f"print({script})" if "compute" in script else script)
    out = subprocess.run([HERE.parent / "target/release/quartile", "run", "job.qtl"], cwd=d, capture_output=True, text=True)
    if out.returncode:
        sys.exit(out.stderr)
    return float(out.stdout) if "compute" in script else None


def main():
    only = [a[5:] for a in sys.argv[1:] if a.startswith("only=")]
    sizes = [int(a) for a in sys.argv[1:] if a.isdigit()] or [10_000, 1_000_000, 10_000_000]
    for n in sizes:
        d = DATA / str(n)
        if not (d / "t.parquet").exists():
            make(d, n)
        rounds = 5 if n <= 1_000_000 else 3
        print(f"{f'{n:,} rows':34}{'Quartile':>10}{'Polars':>10}{'DuckDB':>10}{'pandas':>10}   (ms)")
        for name, script, polars, sql, pandas in JOBS:
            if only and not any(word in name for word in only):
                continue
            query = sql.replace("{d}", str(d))
            runs = [lambda: quartile(d, script), lambda: polars(d),
                    lambda: duckdb.connect().execute(query).fetchall()[0][0], lambda: pandas(d)]
            results = [timed(run, 1 if i == 3 and n > 1_000_000 else rounds) for i, run in enumerate(runs)]
            print(f"{name:34}" + "".join(f"{t:10.0f}" for t, _ in results), flush=True)
            if "compute" in script:
                values = [float(v) for _, v in results]
                assert np.allclose(values, values[0], rtol=1e-9), (name, values)


main()
