"""Run Quartile, a compiled language for data, on pandas and Polars tables."""
import os
import re
import shutil
import subprocess
import sys
import tempfile
from importlib import metadata
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

__all__ = ["Error", "run"]


class Error(Exception):
    """What Quartile says is wrong with a script or its data."""


def _program():
    """The program: $QUARTILE, the one in this package, the PATH, or where the installer puts it."""
    name = "quartile.exe" if os.name == "nt" else "quartile"
    if given := os.environ.get("QUARTILE"):
        return given
    try:
        for file in metadata.files("quartile") or []:
            if file.name == name and file.locate().exists():
                return str(file.locate())
    except metadata.PackageNotFoundError:
        pass
    if home := os.environ.get("QUARTILE_HOME"):
        home = Path(home)
    elif os.name == "nt":
        home = Path(os.environ.get("LOCALAPPDATA", ""), "Quartile")
    else:
        home = Path.home() / ".quartile"
    found = shutil.which("quartile") or shutil.which(str(home / "bin" / name))
    if not found:
        raise FileNotFoundError(
            "The quartile program was not found. Install it from https://github.com/yigit-art/quartile#try-it, "
            "or set the environment variable QUARTILE to its path."
        )
    return found


def _kind(table):
    """The library a table is from. Neither pandas nor Polars is imported for this."""
    for name, attribute in [("pandas", "DataFrame"), ("polars", "DataFrame"), ("polars", "LazyFrame")]:
        module = sys.modules.get(name)
        if module and isinstance(table, getattr(module, attribute)):
            return name
    return "pyarrow" if isinstance(table, pa.Table) else None


def _arrow(name, table):
    kind = _kind(table)
    if kind == "pandas":
        return pa.Table.from_pandas(table, preserve_index=False)
    if kind == "polars":
        return (table.collect() if hasattr(table, "collect") else table).to_arrow()
    if kind == "pyarrow":
        return table
    raise TypeError(f"{name} is a {type(table).__name__}, not a table or the path of a file")


def run(script=None, /, *, file=None, **tables):
    """Runs a script and returns the table of the pipeline that it ends with, if any.

    Every other named argument is a table in the script: a pandas or Polars DataFrame,
    a pyarrow Table, or the path of a CSV or Parquet file. The result is of the same
    kind as the first table; without one, it is a pandas DataFrame if pandas is
    installed, and a pyarrow Table otherwise.

    >>> run("orders |> group city { n = count() }", orders=orders)
    """
    if (script is None) == (file is None):
        raise TypeError("give either a script or file=")
    program = _program()
    with tempfile.TemporaryDirectory(prefix="quartile-") as folder:
        folder = Path(folder)
        result = folder / "result.parquet"
        command = [program, "run", "--result", str(result)]
        for i, (name, table) in enumerate(tables.items()):
            if not isinstance(table, (str, os.PathLike)):
                path = folder / f"{i}.parquet"
                pq.write_table(_arrow(name, table), path, compression="none")
                table = path
            command += ["--let", f"{name}={os.path.abspath(table)}"]
        if file is None:
            # Files that the script names are looked for in the current folder.
            where = folder / "script.qtl"
            where.write_text(script, encoding="utf-8")
            command += ["--folder", os.getcwd()]
            file = where
        done = subprocess.run([*command, str(file)], capture_output=True, encoding="utf-8")
        # Through Python's own output, so that notebooks show it.
        sys.stdout.write(done.stdout)
        if done.returncode:
            raise Error(re.sub(r"^error(\[[a-z-]+\])?: ", "", done.stderr.strip()).replace(f"{folder}{os.sep}", ""))
        if not result.exists():
            return None
        out = pq.ParquetFile(result).read()
    kinds = [kind for kind in map(_kind, tables.values()) if kind]
    kind = kinds[0] if kinds else "pandas"
    if kind == "polars":
        import polars

        return polars.from_arrow(out)
    if kind == "pandas":
        try:
            return out.to_pandas()
        except ImportError:
            pass
    return out
