"""python python/test.py, after `cargo build --release`. With --installed, it tests the package that pip installed."""
import contextlib
import io
import os
import sys
import tempfile
from datetime import date
from pathlib import Path

root = Path(__file__).resolve().parent.parent
if "--installed" not in sys.argv:
    sys.path.insert(0, str(root / "python"))
    name = "quartile.exe" if os.name == "nt" else "quartile"
    os.environ.setdefault("QUARTILE", str(root / "target/release" / name))

import re

import pandas as pd
import polars as pl
import pyarrow as pa
import quartile

orders = pd.DataFrame({"city": ["Lima", "Osaka", "Lima"], "price": [4.0, 6.5, 12.0], "n": [1, None, 3],
                       "day": pd.to_datetime(["2026-01-05", "2026-01-06", "2026-01-07"])}, index=[5, 6, 7])
script = "orders |> group city { n = count(), income = sum(price) } |> sort -income  # the best first"
want = {"city": ["Lima", "Osaka"], "n": [2, 1], "income": [16.0, 6.5]}

got = quartile.run(script, orders=orders)
assert isinstance(got, pd.DataFrame) and got.to_dict("list") == want
got = quartile.run(script, orders=pl.from_pandas(orders))
assert isinstance(got, pl.DataFrame) and got.to_dict(as_series=False) == want
assert quartile.run(script, orders=pl.from_pandas(orders).lazy()).to_dict(as_series=False) == want
got = quartile.run(script, orders=pa.Table.from_pandas(orders))
assert isinstance(got, pa.Table) and got.to_pydict() == want

rates = pl.DataFrame({"city": ["Lima"], "tax": [0.5]})
got = quartile.run("orders |> join rates on city |> derive paid = price * (1 + tax), next = day + 1 |> select paid, next",
                   orders=orders, rates=rates)
assert got.paid.tolist() == [6.0, 18.0] and got.next.tolist() == [date(2026, 1, 6), date(2026, 1, 8)]

out = io.StringIO()
with contextlib.redirect_stdout(out):
    assert quartile.run('print("ş", orders |> compute max(price))\norders |> show', orders=orders) is None
assert out.getvalue().startswith("ş 12.0\n")

try:
    quartile.run("orders\n    |> where n > 1", orders=orders)
    raise SystemExit("this must not run")
except quartile.Error as e:
    assert str(e).startswith("`n` may be missing here\n --> script.qtl:2:14") and "1 of 3 rows" in str(e), e
for wrong in [dict(orders=[1, 2]), dict(orders=orders, file="x.qtl")]:
    try:
        quartile.run(script, **wrong)
        raise SystemExit("this must not run")
    except TypeError:
        pass

with tempfile.TemporaryDirectory() as folder:
    os.chdir(folder)
    orders.to_csv("orders.csv", index=False)
    assert quartile.run('load "orders.csv" |> select price |> take 1').price.tolist() == [4.0]
    assert quartile.run("t |> select price |> take 1", t="orders.csv").price.tolist() == [4.0]
    Path("s.qtl").write_text('load "orders.csv" |> select n |> take 2')
    assert quartile.run(file="s.qtl").n.isna().tolist() == [False, True]
    os.chdir(root)
versions = [re.search(r'^version = "(.*)"', (root / f).read_text(encoding="utf-8"), re.M)[1]
            for f in ["Cargo.toml", "python/pyproject.toml"]]
assert versions[0] == versions[1], versions
print("the Python package works")
