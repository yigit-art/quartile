//! Help for habits from other languages: what a thing is called here.
//!
//! These are looked up only after something was not understood, so a script
//! can use any of these words for its own names.

type Hints = &'static [(&'static [&'static str], &'static str)];

fn find(hints: Hints, word: &str) -> Option<&'static str> {
    let word = word.to_lowercase();
    hints.iter().find(|(words, _)| words.contains(&word.as_str())).map(|(_, help)| *help)
}

const STEPS: Hints = &[
    (&["filter", "query", "having"], "use `where`, such as `|> where price > 10`"),
    (
        &["mutate", "assign", "with_columns", "with_column", "transform", "extend"],
        "use `derive`, such as `|> derive total = price * quantity`",
    ),
    (
        &["groupby", "group_by", "aggregate", "agg", "summarise", "count", "value_counts"],
        "use `group`, such as `|> group city { n = count() }`",
    ),
    (
        &["orderby", "order_by", "order", "arrange", "sort_by", "sort_values"],
        "use `sort`, such as `|> sort -price` for the largest first",
    ),
    (&["head", "limit", "top", "first"], "use `take`, such as `|> take 10`"),
    (&["dropna", "drop_na", "drop_nulls"], "use `drop missing`, such as `|> drop missing age`"),
    (
        &["asfreq", "resample", "upsample", "generate_series", "date_range", "fill_gaps"],
        "use `complete` for days that no row has, such as `|> complete day every day by city`",
    ),
    (&["fillna", "fill_na", "fill_null"], "use `??`, such as `|> derive age = age ?? 0`"),
    (
        &["merge_asof", "join_asof", "asof_join", "asof", "join_last"],
        "use `latest`, such as `|> join rates on currency, latest day`",
    ),
    (&["merge", "inner_join"], "use `join`, such as `|> join cities on city`"),
    (&["print", "display", "collect"], "use `show`"),
    (&["write", "to_csv", "write_csv", "export"], "use `save`, such as `|> save \"out.csv\"`"),
    (
        &["unique", "drop_duplicates", "deduplicate", "dedup"],
        "use `distinct`, such as `|> distinct city`, or `|> distinct` for whole rows",
    ),
    (
        &["fit", "lm", "ols", "regression", "linear_regression", "model"],
        "use `regress`, such as `|> regress price on size, rooms`",
    ),
    (&["corr", "cor", "correlation"], "use `correlate`, such as `|> correlate price, size`"),
    (
        &["ttest", "t_test", "ab_test", "test"],
        "use `compare`, such as `|> compare revenue by variant`",
    ),
    (&["bar", "barplot", "bar_chart", "barh"], "use `bars`, such as `|> bars revenue by city`"),
    (&["box", "boxplot", "box_plot"], "use `boxes`, such as `|> boxes price by city`"),
    (&["hist"], "use `histogram`, such as `|> histogram price`"),
    (
        &["line", "scatter", "chart", "lineplot", "draw"],
        "use `plot`, such as `|> plot revenue by day`",
    ),
    (
        &[
            "over",
            "partition",
            "partition_by",
            "rolling",
            "shift",
            "lag",
            "lead",
            "cumsum",
            "rank",
            "diff",
            "expanding",
        ],
        "use `window`, such as `|> window city { total = running_sum(price) }`",
    ),
    (
        &["pivot_table", "pivot_wider", "spread", "crosstab", "unstack", "dcast", "cast"],
        "use `pivot`, such as `|> pivot city by month { sum(price) }`",
    ),
    (
        &["melt", "pivot_longer", "gather", "stack"],
        "use `unpivot`, such as `|> unpivot jan, feb to month, price`",
    ),
    (
        &["assert", "check", "validate", "verify", "ensure", "require", "constraint"],
        "use `expect`, such as `|> expect price > 0, order is unique`",
    ),
    (
        &["info", "summary"],
        "use `describe`, or `quartile inspect file.csv` for what looks wrong in a file",
    ),
    (&["cov"], "use `covariance`, such as `|> covariance price, size`"),
];

const WINDOWS: Hints = &[
    (&["lag", "shift", "prev"], "use `previous`, such as `previous(price)`"),
    (&["lead"], "use `next`, such as `next(price)`"),
    (&["diff", "delta"], "use `change`, such as `change(price)`"),
    (&["cumsum", "cum_sum"], "use `running_sum`"),
    (&["cummax", "cum_max"], "use `running_max`"),
    (&["cummin", "cum_min"], "use `running_min`"),
    (&["cummean", "cum_mean", "expanding"], "use `running_mean`"),
    (
        &["rolling", "rolling_mean", "moving_average", "moving_avg", "rollmean", "sma"],
        "use `moving_mean`, such as `moving_mean(price, 7)`",
    ),
    (&["rolling_sum"], "use `moving_sum`, such as `moving_sum(price, 7)`"),
    (&["rolling_min"], "use `moving_min`, such as `moving_min(price, 7)`"),
    (&["rolling_max"], "use `moving_max`, such as `moving_max(price, 7)`"),
    (&["cumcount", "cum_count", "index", "row"], "use `row_number()`"),
    (&["min_rank", "dense_rank", "percent_rank"], "use `rank`, such as `rank(price)`"),
];

pub fn window(word: &str) -> Option<&'static str> {
    find(WINDOWS, word)
}

pub fn step(word: &str) -> Option<&'static str> {
    find(STEPS, word)
}

const AGGREGATES: Hints = &[
    (&["avg", "average"], "use `mean`"),
    (&["n", "size", "len", "length"], "use `count()`"),
    (&["nunique", "n_unique", "n_distinct", "count_distinct", "unique"], "use `distinct`"),
    (&["stddev", "stdev", "sd"], "use `std`"),
    (&["total"], "use `sum`"),
    (
        &["percentile", "percentile_cont", "quantile_cont"],
        "use `quantile`, such as `quantile(price, 0.9)`",
    ),
    (&["cov", "covar", "covar_samp"], "use the step `|> covariance price, size`"),
    (&["corr", "cor", "correlation"], "use the step `|> correlate price, size`"),
];

pub fn aggregate(word: &str) -> Option<&'static str> {
    find(AGGREGATES, word)
}

const FUNCTIONS: Hints = &[
    (&["length", "size", "nchar"], "use `len`"),
    (&["substr", "substring"], "use `slice`"),
    (&["strip"], "use `trim`"),
    (&["toupper", "uppercase", "to_upper"], "use `upper`"),
    (&["tolower", "lowercase", "to_lower"], "use `lower`"),
    (&["max2", "greatest", "pmax", "fmax", "maximum"], "use `max`, such as `max(a, b)`"),
    (&["min2", "least", "pmin", "fmin", "minimum"], "use `min`, such as `min(a, b)`"),
    (&["log"], "use `ln` for the natural logarithm, or `log10`"),
    (&["coalesce", "fillna", "ifnull", "nvl"], "use `??`, such as `age ?? 0`"),
    (&["isnull", "is_null", "isna", "is_na", "is_missing"], "write `age is missing`"),
    (&["string", "to_str", "to_string"], "use `str`"),
    (&["int", "parse_int"], "use `to_int` for text, or `round`, `floor` or `ceil` for a float"),
    (&["float", "double", "parse_float"], "use `to_float`"),
    (&["date", "to_datetime", "parse_date"], "use `to_date`, or write a date as `@2026-12-31`"),
    (&["println", "echo", "printf"], "use `print`"),
    (&["read_csv", "open"], "use `load \"file.csv\"`"),
    (&["avg", "average"], "use `mean` in `group`, `summarize` or `compute`"),
];

pub fn function(word: &str) -> Option<&'static str> {
    find(FUNCTIONS, word).or_else(|| {
        let used = find(WINDOWS, word).is_some();
        used.then_some("use the step `|> window`, such as `|> window { before = previous(price) }`")
    })
}

const VALUES: Hints = &[
    (&["null", "none", "nil", "nan", "na"], "a value that is not there is called `missing`"),
    (&["true"], "write `true`"),
    (&["false"], "write `false`"),
];

pub fn value(word: &str) -> Option<&'static str> {
    find(VALUES, word)
}

/// For a character that no part of the language starts with.
pub fn character(rest: &str) -> Option<&'static str> {
    let starts: Hints = &[
        (&["&&"], "write `and`"),
        (&["||"], "write `or`"),
        (&["|"], "steps are joined with `|>`"),
        (&["!"], "write `not`"),
        (&["'", "‘", "’", "“", "”"], "text goes in straight double quotes, such as \"Lima\""),
        (&[";"], "a statement ends with its line"),
        (&["."], "functions are called as `upper(name)`, and columns are used by name alone"),
    ];
    starts.iter().find(|(s, _)| s.iter().any(|s| rest.starts_with(s))).map(|(_, help)| *help)
}

/// For a word or sign where the parser expected something else. `before` is
/// what stands in front of it on the same line.
pub fn unexpected(before: Option<&str>, found: &str) -> Option<&'static str> {
    if let Some(before) = before {
        match (before, found) {
            ("print", _) => return Some("write brackets, such as `print(x)`"),
            ("def" | "function" | "func" | "fun", _) => {
                return Some(
                    "a function starts with `fn`, such as `fn double(x: int) -> int { x * 2 }`",
                );
            }
            ("var" | "const" | "val", _) => {
                return Some("a variable starts with `let`, or `let mut` if it changes");
            }
            ("import" | "from" | "use", _) => {
                return Some(
                    "the built-in functions are always there; for your own in another file, write \
                     `import net from \"prices.qtl\"`",
                );
            }
            ("+" | "-" | "*" | "/", "=") => return Some("write it out, such as `x = x + 1`"),
            ("*", "*") => return Some("use `pow(x, 2.0)`"),
            _ => {}
        }
    }
    Some(match found.to_lowercase().as_str() {
        "=" => "`=` gives a name its value; write `==` to compare",
        "//" if before.is_none() => "a comment starts with `#`",
        "desc" | "descending" => "write a minus for the largest first, such as `|> sort -price`",
        "asc" | "ascending" => "the smallest come first already",
        "then" => "write `if a > b { a } else { b }`",
        "if" => "the condition comes first: `if a > b { a } else { b }`",
        "between" => "write `a >= 1 and a <= 9`",
        "like" => "use `contains(name, \"text\")` or `starts_with(name, \"text\")`",
        "as" => "the new name comes first, such as `|> derive total = price * quantity`",
        "[" => "columns are used by name inside a step, such as `|> where age > 30`",
        _ => return None,
    })
}
