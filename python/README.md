# Quartile for Python

Runs [Quartile](https://github.com/yigit-art/quartile) scripts on tables that you have in Python:

```sh
pip install quartile
```

This also installs the `quartile` command, for Linux (glibc 2.34 or newer), macOS and Windows.

```python
import pandas as pd
import quartile

orders = pd.DataFrame({"city": ["Lima", "Osaka", "Lima"], "price": [4.0, 6.5, 12.0]})

quartile.run("""
    orders
        |> where price > 3
        |> group city { n = count(), income = sum(price) }
        |> sort -income
""", orders=orders)
```

```
    city  n  income
0   Lima  2    16.0
1  Osaka  1     6.5
```

- Every named argument is a table in the script: a pandas or Polars `DataFrame`, a pyarrow `Table`, or the path of a CSV
  or Parquet file.
- If the script ends with a pipeline, its table is returned, as the same kind as the first table that you
  gave. What the script shows or prints is printed.
- The script is checked against your tables before it runs. A mistake raises `quartile.Error`, with the same message as on
  the command line.
- `file="report.qtl"` runs a script from a file, next to its own data.

Tables are handed over as temporary Parquet files, so small calls take some milliseconds. The index of a pandas
table is not passed on; use `reset_index()` if you need it.
