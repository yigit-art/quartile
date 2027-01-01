"""Checks `window`, `pivot` and `unpivot` against pandas on random tables.

    cargo build --release && python bench/compare_windows.py [ROUNDS]
"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
import pandas as pd

QUARTILE = Path(__file__).parent.parent / "target/release/quartile"
CALLS = """
    n = row_number(), low = rank(x), high = rank(-k), word = rank(s)
    before = previous(a), after = next(x, N), step = change(x), far = change(k, N)
    total = running_sum(k), sum_x = running_sum(x), avg = running_mean(x), least = running_min(x), most = running_max(k)
    m_sum = moving_sum(k, N), m_sum_x = moving_sum(x, N), m_avg = moving_mean(x, N)
    m_least = moving_min(x, N), m_most = moving_max(k, N)
    all = sum(x), mid = median(x), rows = count()
"""


def windows(t, by, n):
    g = t.groupby(by, sort=False) if by else t.groupby(np.zeros(len(t)), sort=False)
    flat = lambda column: column.droplevel(list(range(column.index.nlevels - 1))).sort_index()
    roll = lambda c: g[c].rolling(n)
    down = t.assign(d=-t.k).groupby(by or np.zeros(len(t)), sort=False).d
    return t.assign(
        n=g.cumcount() + 1,
        low=g.x.rank(method="min"), high=down.rank(method="min"), word=g.s.rank(method="min"),
        before=g.a.shift(1), after=g.x.shift(-n), step=g.x.diff(), far=g.k.diff(n),
        total=g.k.cumsum(), sum_x=g.x.cumsum(), avg=g.x.cumsum() / (g.cumcount() + 1),
        least=g.x.cummin(), most=g.k.cummax(),
        m_sum=flat(roll("k").sum()), m_sum_x=flat(roll("x").sum()), m_avg=flat(roll("x").mean()),
        m_least=flat(roll("x").min()), m_most=flat(roll("k").max()),
        all=g.x.transform("sum"), mid=g.x.transform("median"), rows=g.x.transform("size"),
    )


def same(got, want, what):
    want = want.reset_index(drop=True)
    want.columns = [str(c) for c in want.columns]
    pd.testing.assert_frame_equal(got, want, check_dtype=False, rtol=1e-8, atol=1e-7, obj=what)


def round_(seed):
    rng = np.random.default_rng(seed)
    n = int(rng.choice([1, 2, 50, 1000, 100_000]))
    size = int(rng.choice([1, 2, 7, 100]))
    t = pd.DataFrame({
        "k": rng.integers(-50, 50, n),
        "s": rng.choice([f"s{i}" for i in range(12)], n),
        "g": rng.integers(0, int(rng.choice([1, 20, n])), n),
        "a": pd.array(rng.integers(-5, 40, n), dtype="Int64"),
        "x": rng.normal(0, 10, n).round(2) + 0.005,
    })
    t.loc[rng.random(n) < 0.1, "a"] = pd.NA
    t.loc[0, "a"] = 3
    calls = CALLS.replace("N", str(size))
    script = f"""
let t = load "t.csv"
t |> window {{ {calls} }} |> save "o1.csv"
t |> window g {{ {calls} }} |> save "o2.csv"
t |> window s, g {{ {calls} }} |> save "o3.csv"
t |> pivot g by s {{ sum(x) }} |> save "o4.csv"
t |> pivot g, k by s in ["s3", "s1", "s5"] {{ count() }} |> save "o5.csv"
t |> pivot s by k {{ mean(x) }} |> save "o6.csv"
t |> unpivot k, a to name, value |> save "o7.csv"
"""
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        t.to_csv(d / "t.csv", index=False)
        (d / "s.qtl").write_text(script)
        env = dict(os.environ, QUARTILE_THREADS=str(rng.choice([1, 3, 4])))
        if rng.random() < 0.4:
            env["QUARTILE_BATCH"] = str(rng.choice([100, 5000]) if n <= 1000 else 1_000_000)
        if n <= 1000 and rng.random() < 0.5:
            env["QUARTILE_INTERPRET"] = "1"
        subprocess.run([QUARTILE, "run", d / "s.qtl"], check=True, env=env)
        o = [pd.read_csv(d / f"o{i}.csv") for i in range(1, 8)]

    w = t.assign(a=t.a.astype("float64"))
    for got, by in zip(o, ([], ["g"], ["s", "g"])):
        same(got, windows(w, by, size), f"window {by}")

    def wide(t, rows, by, value, how, columns=None):
        keys = rows + [by]
        cells = t.groupby(keys, sort=False)[value].agg(how).unstack(by)
        cells = cells.reindex(columns=columns or sorted(t[by].unique()))
        order = pd.MultiIndex.from_frame(t[rows].drop_duplicates())
        cells = cells.reindex(order if len(rows) > 1 else order.get_level_values(0))
        return cells.reset_index()

    same(o[3], wide(t, ["g"], "s", "x", "sum"), "pivot")
    listed = ["s3", "s1", "s5"]
    some = t[t.s.isin(listed)]
    if len(some):
        same(o[4], wide(some, ["g", "k"], "s", "x", "size", listed).fillna(0), "pivot in")
    else:
        assert len(o[4]) == 0
    same(o[5], wide(t, ["s"], "k", "x", "mean"), "pivot by number")
    long = w.melt(["s", "g", "x"], ["k", "a"], "name", "value", ignore_index=False)
    same(o[6], long.sort_index(kind="stable"), "unpivot")


if __name__ == "__main__":
    rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 20
    for seed in range(rounds):
        round_(seed)
    print(f"{rounds} rounds agree")
