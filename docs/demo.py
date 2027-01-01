"""python docs/demo.py, after `cargo build --release`: draws docs/demo.svg for the README.

What the terminal shows is what Quartile prints for these scripts.
"""
import re
import subprocess
import tempfile
from html import escape
from pathlib import Path

root = Path(__file__).resolve().parent.parent
before = (root / "examples/orders.csv").read_text()
lines = ['load "orders.csv"', "    |> derive paid = price * quantity * (1 - discount)", "    |> group city { revenue = sum(paid) }",
         "    |> sort -revenue", "    |> bars revenue by city"]
fixed = "    |> derive paid = price * quantity * (1 - (discount ?? 0.0))"


def run(second):
    with tempfile.TemporaryDirectory() as folder:
        Path(folder, "orders.csv").write_text(before)
        Path(folder, "report.qtl").write_text("\n".join([lines[0], second, *lines[2:]]))
        done = subprocess.run([root / "target/release/quartile", "run", "report.qtl"], cwd=folder, capture_output=True,
                              encoding="utf-8")
        return (done.stdout + done.stderr).rstrip("\n").split("\n")


WIDTH, CHAR, LINE, LEFT = 860, 8.4, 21, 24
LENGTH = 15.0  # seconds
INK, SOFT, TEAL, ORANGE, VIOLET, RED = "#e4e8e8", "#98a4a6", "#58c4bc", "#f0a35c", "#bfa2ea", "#ff8f85"
out, rules = [], []


def text(x, y, s, color):
    """Every piece has its exact width, whatever font there is."""
    if s.strip():
        x += (len(s) - len(s.lstrip())) * CHAR
        s = s.strip()
        size = f'textLength="{len(s) * CHAR:.1f}" lengthAdjust="spacingAndGlyphs"'
        out.append(f'<text x="{x:.1f}" y="{y}" fill="{color}" {size}>{escape(s)}</text>')


def code(y, line):
    words = re.compile(r'("[^"]*")|(\b\d[\d.]*)|(\b(?:load|derive|group|sort|bars|by)\b)|(\|>|\?\?)|([^"\d|?]+?(?=\b(?:load|derive|group|sort|bars|by)\b|["\d|?]|$))|(.)')
    for m in words.finditer(line):
        color = next(c for c, g in zip([ORANGE, VIOLET, TEAL, TEAL, INK, INK], m.groups()) if g)
        text(LEFT + m.start() * CHAR, y, m[0], color)


def terminal(y, line, color):
    blocks = "▏▎▍▌▋▊▉█"
    bar = re.search(f"[{blocks}]+", line)
    if not bar:
        return text(LEFT, y, line, color)
    text(LEFT, y, line[: bar.start()], color)
    eighths = sum(blocks.index(c) + 1 for c in bar[0])
    out.append(f'<rect x="{LEFT + bar.start() * CHAR:.1f}" y="{y - 13}" width="{eighths / 8 * CHAR:.1f}" height="16" fill="{TEAL}"/>')
    text(LEFT + bar.end() * CHAR, y, line[bar.end():], color)


def shown(start, end, draw, still=False):
    """Draws something that is only there from one second to another. `still` is for people who do not want motion."""
    name = f"s{len(rules)}"
    a, b = start / LENGTH * 100, end / LENGTH * 100
    steps = [(0, int(start == 0))] + [(a, 1)] * (start > 0) + [(b, 0)] * (end < LENGTH)
    frames = "".join(f"{p:.2f}%{{opacity:{o}}}" for p, o in steps) + f"100%{{opacity:{int(end == LENGTH)}}}"
    rules.append(f"@keyframes {name}{{{frames}}}.{name}{{opacity:{int(still)};animation:{name} {LENGTH}s step-end infinite}}")
    out.append(f'<g class="{name}">')
    draw()
    out.append("</g>")


top, bottom = 58, 210
for i, line in enumerate(lines):
    if i != 1:
        code(top + i * LINE, line)

# The second line while it is being written: first the bracket, then the rest.
at = lines[1].index("discount")
states = [lines[1], lines[1][:at] + "(" + lines[1][at:]]
rest = fixed[len(lines[1]):]
states += [states[1][:-1] + rest[:n] + ")" for n in range(1, len(rest) + 1)]
states[-1] = fixed
typing, pace, saved = 6.0, 0.16, 8.8
times = [0] + [typing + i * pace for i in range(len(states) - 1)] + [LENGTH]
for i, state in enumerate(states):
    last = i == len(states) - 1

    def draw(state=state, i=i):
        code(top + LINE, state)
        if i:
            column = at + 1 if i == 1 else len(state) - (0 if i == len(states) - 1 else 1)
            out.append(f'<rect x="{LEFT + column * CHAR:.1f}" y="{top + LINE - 15}" width="2" height="19" fill="{ORANGE}"/>')

    shown(times[i], times[i + 1], draw, last)
shown(typing, saved, lambda: out.append(f'<circle cx="{LEFT + 11.5 * CHAR:.1f}" cy="24" r="4" fill="{ORANGE}"/>'))


def error():
    for i, line in enumerate(run(lines[1])):
        help = line.lstrip().startswith("=")
        # The long line with the advice goes over two.
        parts = [line] if len(line) < 96 else [line[: line.rindex(" ", 0, 90)], " " * 10 + line[line.rindex(" ", 0, 90):].strip()]
        for j, part in enumerate(parts):
            terminal(bottom + (i + 1 + j) * LINE, part, RED if i == 0 or "^" in line else SOFT if help else INK)


def chart():
    for i, line in enumerate(run(fixed)):
        terminal(bottom + (i + 1) * LINE, line, INK)


text(LEFT, bottom, "$ quartile run report.qtl --watch", SOFT)
shown(1.2, saved, error)
shown(saved + 0.3, LENGTH, chart, True)

height = bottom + 9 * LINE
alt = "A script is run. Quartile stops before it starts, because some rows have no discount. The script gets a replacement, and a chart appears."
head = f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" width="{WIDTH}" height="{height}" role="img" aria-label="{alt}">
<style>text{{font:14px ui-monospace,SFMono-Regular,Menlo,Consolas,"DejaVu Sans Mono",monospace;white-space:pre}}{"".join(rules)}@media(prefers-reduced-motion:reduce){{g{{animation:none!important}}}}</style>
<rect width="{WIDTH}" height="{height}" rx="10" fill="#14181a"/>
<path d="M10 0H{WIDTH - 10}a10 10 0 0 1 10 10V36H0V10A10 10 0 0 1 10 0ZM0 {bottom - 44}H{WIDTH}V{bottom - 20}H0Z" fill="#1b2023"/>
<text x="{LEFT}" y="28" fill="{SOFT}">report.qtl</text><text x="{LEFT}" y="{bottom - 27}" fill="{SOFT}">terminal</text>
'''
(root / "docs/demo.svg").write_text(head + "\n".join(out) + "\n</svg>\n", encoding="utf-8")
