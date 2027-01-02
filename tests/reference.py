"""Writes tests/programs/reference.qtl: results of pandas, SciPy and statsmodels that Quartile has to agree with.

    pip install pandas scipy statsmodels
    python3 tests/reference.py
"""
from pathlib import Path

import pandas as pd
import statsmodels.api as sm
from scipy import stats

HERE = Path(__file__).parent
people = pd.read_csv(HERE / "data/visitors.csv")
people["is_b"] = (people.variant == "B").astype(float)
people["bought"] = people.bought.astype(float)
seconds, pages = people.seconds.astype(float), people.pages.astype(float)
# Large values that differ little are where a careless formula goes wrong.
people["far"] = far = seconds + 1e9
lines = []


def same(made, wanted, far=False):
    lines.append(f"same({made}, {float(wanted)!r}{', 0.000001' if far else ', 0.000000001'})")


def table(steps, columns):
    for name, wanted in columns.items():
        same(f"all |> {steps} |> drop missing {name} |> compute first({name})", wanted)


for share in (0, 0.01, 0.25, 0.5, 0.9, 1):
    same(f"all |> compute quantile(seconds, {share})", seconds.quantile(share))
for name in ("mean", "median", "std", "variance"):
    wanted = getattr(seconds, {"variance": "var"}.get(name, name))()
    same(f"all |> compute {name}(seconds)", wanted)
    if name in ("std", "variance"):
        same(f"all |> compute {name}(far)", getattr(far, {"variance": "var"}.get(name, name))(), far=True)
about = people.describe()
for name, theirs in dict(mean="mean", std="std", min="min", q1="25%", median="50%", q3="75%", max="max").items():
    table('describe pages, seconds |> where column == "seconds"', {name: about.seconds[theirs]})
table('correlate seconds, pages |> where column == "pages"', dict(seconds=seconds.corr(pages)))
table('covariance seconds, pages |> where column == "pages"', dict(seconds=seconds.cov(pages), pages=pages.var()))

for step, test in (("compare seconds to 60", stats.ttest_1samp(seconds - 60, 0)),
                   ("compare seconds to pages", stats.ttest_rel(seconds, pages))):
    ends = test.confidence_interval()
    table(step, dict(low=ends.low, high=ends.high, p_value=test.pvalue))
a, b = (seconds[people.variant == v] for v in "AB")
test = stats.ttest_ind(b, a, equal_var=False)
ends = test.confidence_interval()
table('compare seconds by variant |> where variant == "B"',
      dict(difference=b.mean() - a.mean(), low=ends.low, high=ends.high, p_value=test.pvalue))

model = sm.OLS(seconds, sm.add_constant(people[["pages", "is_b"]])).fit()
ends = model.conf_int()
for term, theirs in (("intercept", "const"), ("pages", "pages"), ("is_b", "is_b")):
    table(f'regress seconds on pages, is_b |> where term == "{term}"', dict(
        estimate=model.params[theirs], std_error=model.bse[theirs], low=ends[0][theirs], high=ends[1][theirs],
        p_value=model.pvalues[theirs], r_squared=model.rsquared))

(HERE / "programs/reference.qtl").write_text('''# Made by tests/reference.py: results of pandas, SciPy and statsmodels. Do not change it by hand.
let all = load "../data/visitors.csv" |> derive is_b = variant == "B", far = seconds + 1000000000.0

fn same(made: float?, wanted: float, share: float) {
    let made = made ?? 1e300
    if abs(made - wanted) > share * max(abs(wanted), 1e-3) {
        print("got", made, "but the others say", wanted)
    }
}

''' + "\n".join(lines) + f'\nprint("compared {len(lines)} numbers")\n')
print(len(lines), "numbers")
