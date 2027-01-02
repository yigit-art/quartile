"""Compares random calculations with Python, compiled and interpreted.

    python bench/calculations.py 500        # programs to try
    python bench/calculations.py 500 9000   # the same, starting at program 9000
"""

import collections
import csv
import math
import os
import random
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

PROGRAM = Path(__file__).parent.parent / "target/release" / ("quartile.exe" if os.name == "nt" else "quartile")
LARGEST = 2**63 - 1


class Stop(Exception):
    """Quartile stops with an error here."""


def whole(value):
    if abs(value) > LARGEST:
        raise Stop
    return value


def missing(value):
    return value is None or isinstance(value, float) and math.isnan(value)


def divide(a, b):
    if b == 0:
        raise Stop
    try:
        return float(a) / float(b)
    except OverflowError:
        return math.inf


CALCULATE = {"+": lambda a, b: a + b, "-": lambda a, b: a - b, "*": lambda a, b: a * b, "/": divide}
COMPARE = {
    "==": lambda a, b: a == b,
    "!=": lambda a, b: a != b,
    "<": lambda a, b: a < b,
    "<=": lambda a, b: a <= b,
    ">": lambda a, b: a > b,
    ">=": lambda a, b: a >= b,
}
# Columns that are always there, and columns with missing values.
COLUMN = {"int": "a", "float": "x", "bool": "k"}
GAPS = {"int": "b", "float": "y"}


class Maker:
    """Every method returns the Quartile text and a function that gives Python's answer for a row."""

    def __init__(self, random):
        self.r = random

    def literal(self, kind):
        r = self.r
        if kind == "int":
            large = r.choice([1, 2, LARGEST, -LARGEST, 2**31, 2**32, 2**51 - 1, 2**53 + 1])
            value = r.choice([0, 1, -1, 2, 3, 7, 10, 100, r.randrange(-50, 50), large])
        elif kind == "float":
            value = r.choice([0.0, -0.0, 1.0, -1.0, 0.5, 0.1, 1e300, 1e-300, 2.5, 1e16, round(r.uniform(-9, 9), 2)])
        else:
            value = r.random() < 0.5
        text = str(value).lower() if kind == "bool" else repr(value)
        return f"({text})" if text[0] == "-" else text, lambda row: value

    def gaps(self, kind, depth):
        name = GAPS[kind]
        if depth <= 0 or self.r.random() < 0.6:
            return name, lambda row: row[name]
        a, f = self.make(kind, depth - 1)
        c, when = self.make("bool", depth - 1)
        return f"(if {c} {{ missing }} else {{ {a} }})", lambda row: None if when(row) else f(row)

    def make(self, kind, depth):
        r = self.r
        if depth <= 0 or r.random() < 0.12:
            if r.random() < 0.4:
                return self.literal(kind)
            return COLUMN[kind], lambda row: row[COLUMN[kind]]
        chance = r.random()
        if chance < 0.13:
            c, when = self.make("bool", depth - 1)
            a, f = self.make(kind, depth - 1)
            b, g = self.make(kind, depth - 1)
            return f"(if {c} {{ {a} }} else {{ {b} }})", lambda row: f(row) if when(row) else g(row)
        if chance < 0.25 and kind != "bool":
            a, f = self.gaps(kind, depth - 1)
            b, g = self.make(kind, depth - 1)
            return f"({a} ?? {b})", lambda row: g(row) if missing(v := f(row)) else v
        return getattr(self, kind)(depth - 1)

    def int(self, depth):
        sign = self.r.choice("+-*+-*n")
        a, f = self.make("int", depth)
        if sign == "n":
            return f"(-{a})", lambda row: -f(row)
        b, g = self.make("int", depth)
        return f"({a} {sign} {b})", lambda row: whole(CALCULATE[sign](f(row), g(row)))

    def float(self, depth):
        sign = self.r.choice(["+", "-", "*", "/", "whole", "mixed", "mixed", "-x", "abs", "sqrt"])
        a, f = self.make("int" if sign in ("whole", "mixed") else "float", depth)
        if sign == "-x":
            return f"(-{a})", lambda row: -f(row)
        if sign == "abs":
            return f"abs({a})", lambda row: abs(f(row))
        if sign == "sqrt":
            return f"sqrt({a})", lambda row: math.sqrt(v) if (v := f(row)) >= 0 else math.nan
        b, g = self.make("int" if sign == "whole" else "float", depth)
        sign = {"whole": "/", "mixed": self.r.choice("+-*")}.get(sign, sign)
        return f"({a} {sign} {b})", lambda row: CALCULATE[sign](float(f(row)), float(g(row)))

    def bool(self, depth):
        sort = self.r.choice(["and", "or", "not", "missing", "int", "int", "float", "float", "mixed"])
        if sort == "missing":
            a, f = self.gaps(self.r.choice(["int", "float"]), depth)
            no = self.r.random() < 0.5
            return f"({a} is {'not ' if no else ''}missing)", lambda row: missing(f(row)) != no
        kinds = {"int": ("int", "int"), "float": ("float", "float"), "mixed": ("int", "float")}
        first, second = kinds.get(sort, ("bool", "bool"))
        a, f = self.make(first, depth)
        if sort == "not":
            return f"(not {a})", lambda row: not f(row)
        b, g = self.make(second, depth)
        if sort == "and":
            return f"({a} and {b})", lambda row: f(row) and g(row)
        if sort == "or":
            return f"({a} or {b})", lambda row: f(row) or g(row)
        sign = self.r.choice(list(COMPARE))
        number = float if sort == "mixed" else lambda value: value
        return f"({a} {sign} {b})", lambda row: COMPARE[sign](number(f(row)), g(row))


def table(r):
    large = r.random() < 0.3
    extreme = [LARGEST, -LARGEST, 2**51, -(2**51), 2**52 - 1, 2**31, -(2**31), 4 * 10**9]
    rows = [
        {
            "a": r.choice([0, 1, -1, 5, -7, 12, 100, r.randrange(-99, 99), r.choice(extreme) if large else 4]),
            "b": r.choice([None, 0, 3, -4]),
            "x": r.choice([0.0, 1.5, -2.5, 0.1, 1e10, -1e-5, 1e308]),
            "y": r.choice([None, 0.0, 2.25, -3.0]),
            "k": r.random() < 0.5,
        }
        for _ in range(r.choice([2, 3, 9, 70, 201]))
    ]
    # A column needs a value to have a type, and a missing value to allow `??`.
    rows[0] |= {"b": 3, "y": 2.25}
    rows[-1] |= {"b": None, "y": None}
    return rows


def same(expected, text):
    if missing(expected):
        return text == ""
    if isinstance(expected, bool):
        return text == str(expected).lower()
    if isinstance(expected, int):
        return text == str(expected)
    return text != "" and float(text) == expected


def attempt(seed, folder):
    r = random.Random(seed)
    maker = Maker(r)
    rows = table(r)
    depth = r.choice([2, 3, 4, 5])
    results = [maker.make(r.choice(["int", "float", "float", "bool"]), depth) for _ in range(r.choice([1, 1, 2]))]
    filters = [maker.make("bool", r.choice([1, 2])) for _ in range(r.choice([0, 0, 1, 2]))]

    def value(v):
        return "missing" if v is None else str(v).lower() if isinstance(v, bool) else repr(v)

    script = "table {\n"
    script += "".join(f"    {name} = [{', '.join(value(row[name]) for row in rows)}],\n" for name in rows[0])
    script += "}\n" + "".join(f"    |> where {text}\n" for text, _ in filters)
    script += "    |> derive " + ", ".join(f"r{i} = {text}" for i, (text, _) in enumerate(results)) + "\n"
    script += "    |> select " + ", ".join(f"r{i}" for i in range(len(results))) + "\n"
    try:
        kept = [row for row in rows if all(f(row) for _, f in filters)]
        expected = [[f(row) for _, f in results] for row in kept]
    except Stop:
        expected = None

    problems = []
    for way, extra in {"compiled": {}, "interpreted": {"QUARTILE_INTERPRET": "1"}}.items():
        file = Path(folder) / f"{seed}-{way}.qtl"
        answer = file.with_suffix(".csv")
        file.write_text(script + f'    |> save "{answer.name}"\n', encoding="utf-8")
        run = subprocess.run(
            [PROGRAM, "run", file], capture_output=True, text=True, encoding="utf-8", env=os.environ | extra, timeout=60
        )
        if expected is None or run.returncode:
            if expected is not None or run.returncode != 1 or not run.stderr.startswith("error"):
                problems.append(f"{way}: exit code {run.returncode}, expected {expected and expected[:2]}\n{run.stderr}")
            continue
        with open(answer, encoding="utf-8", newline="") as lines:
            found = [row or [""] for row in csv.reader(lines)][1:]
        wrong = [pair for pair in zip(expected, found) if not all(map(same, *pair))]
        if wrong or len(found) != len(expected):
            problems.append(f"{way}: {len(found)} rows for {len(expected)}, different: {wrong[:2]}")
    return seed, expected is None, problems, script


def main():
    count = int(sys.argv[1]) if len(sys.argv) > 1 else 300
    start = int(sys.argv[2]) if len(sys.argv) > 2 else 0
    totals = collections.Counter()
    with tempfile.TemporaryDirectory() as folder, ThreadPoolExecutor(os.cpu_count()) as pool:
        for seed, stops, problems, script in pool.map(lambda seed: attempt(seed, folder), range(start, start + count)):
            totals["errors, as expected" if stops else "results"] += 1
            if problems:
                totals["WRONG"] += 1
                print(f"program {seed}\n{script}", *problems, sep="\n")
    print(", ".join(f"{number} {name}" for name, number in totals.items()))
    sys.exit(totals["WRONG"] > 0)


if __name__ == "__main__":
    main()
