"""Checks reading and writing Parquet files against pyarrow and Polars.

    cargo build --release && python bench/compare_parquet.py [ROUNDS]
"""
import os
import subprocess
import sys
import tempfile
from datetime import date, datetime, timedelta
from decimal import Decimal
from pathlib import Path

import numpy as np
import polars as pl
import pyarrow as pa
import pyarrow.parquet as pq

QUARTILE = Path(__file__).parent.parent / "target/release/quartile"


def table(rng, n):
    def some(values, share=0.1):
        gone = rng.random(n) < share
        gone[0] = False
        return [None if g else v for g, v in zip(gone, values)]

    first = date(1960, 1, 1)
    days = [first + timedelta(int(d)) for d in rng.integers(0, 40000, n)]
    times = [datetime(1960, 1, 1) + timedelta(microseconds=int(m)) for m in rng.integers(0, 3 * 10**15, n)]
    midnights = [datetime(d.year, d.month, d.day) for d in days]
    words = [f"s{i}" for i in rng.integers(0, 30, n)]
    small = [Decimal(int(v)).scaleb(-2) for v in rng.integers(-10**6, 10**6, n)]
    return pa.table({
        "i64": rng.integers(-10**15, 10**15, n),
        "i8": pa.array(some(rng.integers(-100, 100, n).tolist()), pa.int8()),
        "u32": pa.array(rng.integers(0, 2**32, n), pa.uint32()),
        "u64": pa.array(rng.integers(0, 2**63, n).tolist(), pa.uint64()),
        "f64": some(rng.normal(0, 1e6, n).tolist()),
        "f32": pa.array(rng.normal(0, 10, n), pa.float32()),
        "flag": some((rng.random(n) < 0.3).tolist()),
        "word": some(words),
        "kind": pa.array(words).dictionary_encode(),
        "text": pa.array([f"ş{i}, \"q\"\n" for i in range(n)], pa.large_string()),
        "day": some(days),
        "ms": pa.array(some(times), pa.timestamp("us")).cast(pa.timestamp("ms"), safe=False),
        "ns": pa.array(times, pa.timestamp("us")).cast(pa.timestamp("ns")),
        "midnight": pa.array(some(midnights), pa.timestamp("us")),
        "small": pa.array(some(small), pa.decimal128(9, 2)),
        "wide": pa.array(small, pa.decimal128(30, 2)),
    })


def expected(t):
    """What Quartile makes of each column."""
    out = {}
    for name in t.column_names:
        values = t[name].to_pylist()
        if name in ("ms", "ns"):
            values = t[name].cast(pa.timestamp("us")).to_pylist()
        elif name == "midnight":
            values = [v and v.date() for v in values]
        elif name in ("small", "wide"):
            values = [None if v is None else float(v) for v in values]
        out[name] = values
    return out


rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 20
for seed in range(rounds):
    rng = np.random.default_rng(seed)
    t = table(rng, int(rng.choice([1, 7, 500, 20_000])))
    want = expected(t)
    env = dict(os.environ, QUARTILE_THREADS=str(rng.choice([1, 4])))
    if rng.random() < 0.5:
        env["QUARTILE_BATCH"] = "1000"
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        size = int(rng.choice([100, 7000, 10**6]))
        if seed % 4 == 3:
            pl.from_arrow(t).with_columns(pl.col("kind").cast(pl.String)).write_parquet(d / "t.parquet", row_group_size=size)
        else:
            pq.write_table(t, d / "t.parquet", row_group_size=size,
                           compression=str(rng.choice(["none", "snappy", "gzip", "zstd", "lz4", "brotli"])),
                           data_page_version=str(rng.choice(["1.0", "2.0"])),
                           use_dictionary=bool(rng.random() < 0.7),
                           store_decimal_as_integer=bool(rng.random() < 0.5),
                           use_deprecated_int96_timestamps=bool(rng.random() < 0.2))
        (d / "s.qtl").write_text('let t = load "t.parquet"\nt |> save "all.parquet"\n'
                                 't |> where i64 > 0 |> select word, f64, i64 |> save "some.pq"\n'
                                 't |> save "all.csv"\n')
        (d / "s2.qtl").write_text('load "all.csv" |> save "again.parquet"\n')
        for script in ["s.qtl", "s2.qtl"]:
            subprocess.run([QUARTILE, "run", d / script], check=True, env=env)
        got = pq.read_table(d / "all.parquet")
        for name, values in want.items():
            assert got[name].to_pylist() == values, f"{name}, round {seed}"
        pl.read_parquet(d / "all.parquet")
        keep = [i for i, v in enumerate(want["i64"]) if v > 0]
        some = pq.read_table(d / "some.pq")
        for name in ["word", "f64", "i64"]:
            assert some[name].to_pylist() == [want[name][i] for i in keep], name
        again = pq.read_table(d / "again.parquet")
        for name in ["i64", "f64", "word", "day", "ns", "text"]:
            assert again[name].to_pylist() == want[name], f"{name} after CSV, round {seed}"
print(f"{rounds} rounds agree with pyarrow and Polars")
