"""Runs the Jupyter kernel the way Jupyter does.

    pip install jupyter_kernel_test && cargo build && python tests/jupyter.py
"""

import os
import pathlib
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent
ENDING = ".exe" if os.name == "nt" else ""
PROGRAMS = [ROOT / "target" / kind / f"quartile{ENDING}" for kind in ("debug", "release")]
NEWEST = max((p for p in PROGRAMS if p.exists()), key=lambda p: p.stat().st_mtime)

os.environ["JUPYTER_DATA_DIR"] = tempfile.mkdtemp()
subprocess.run([NEWEST, "jupyter"], check=True)
os.chdir(ROOT / "tests" / "data")

import jupyter_kernel_test  # noqa: E402  It looks for kernels when it is loaded.


class Protocol(jupyter_kernel_test.KernelTests):
    kernel_name = "quartile"
    language_name = "quartile"
    file_extension = ".qtl"
    code_hello_world = 'print("hello, world")'
    code_generate_error = "print(nope)"
    completion_samples = [{"text": "let city = 3\nprint(ci", "matches": {"city"}}]
    complete_code_samples = ["let x = 1"]
    incomplete_code_samples = ["if 1 < 2 {", 'let t = load "a.csv" |>']
    code_inspect_sample = "upper"
    code_display_data = [
        {"code": "table { a = [1] }", "mime": "text/html"},
        {"code": 'table { a = [1], b = ["x"] } |> bars a by b', "mime": "image/svg+xml"},
    ]


class Session(unittest.TestCase):
    def setUp(self):
        from jupyter_client.manager import start_new_kernel

        self.manager, self.client = start_new_kernel(kernel_name="quartile")

    def tearDown(self):
        self.client.stop_channels()
        self.manager.shutdown_kernel(now=True)

    def run_cell(self, code):
        shown = []
        reply = self.client.execute_interactive(
            code, output_hook=lambda m: shown.append(m["content"]), timeout=30
        )
        texts = [c.get("text") or c.get("data", {}).get("text/plain") or "" for c in shown]
        return reply["content"], "".join(texts)

    def test_cells_know_each_other(self):
        self.run_cell('let people = load "people.csv"')
        reply, text = self.run_cell("people |> take 1")
        self.assertEqual(reply["status"], "ok")
        self.assertIn("name", text)
        reply, _ = self.run_cell("people |> where age > 30")
        self.assertIn("may be missing", reply["evalue"])
        code = "people |> where ag"
        self.client.complete(code)
        self.assertEqual(self.client.get_shell_msg(timeout=10)["content"]["matches"][0], "age")

    def test_a_cell_can_be_stopped(self):
        self.client.execute("while true { }")
        time.sleep(0.5)
        self.manager.interrupt_kernel()
        reply = self.client.get_shell_msg(timeout=10)["content"]
        self.assertEqual(reply["evalue"], "stopped")
        self.assertEqual(self.run_cell("1 + 1")[1], "2\n")

    def test_cells_after_an_error_do_not_run(self):
        for code in ["print(nope)", "print(1)"]:
            self.client.execute(code)
        answers = [self.client.get_shell_msg(timeout=10)["content"]["status"] for _ in range(2)]
        self.assertEqual(answers, ["error", "aborted"])


if __name__ == "__main__":
    unittest.main(argv=sys.argv[:1])
