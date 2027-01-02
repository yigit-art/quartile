//! Runs every script in `tests/programs` and `tests/errors`, and `quartile inspect`
//! on every file in `tests/inspect`, and compares the output with the `.out` file next to it.
//!
//! After an intended change, `BLESS=1 cargo test --test golden` rewrites the
//! `.out` files; look at the difference before committing it.
use std::path::Path;
use std::process::Command;

/// `kind` is the ending of the files to run.
fn check(dir: &str, kind: &str, succeeds: bool, settings: &[(&str, &str)]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut wrong = Vec::new();
    let mut count = 0;
    for entry in std::fs::read_dir(root.join("tests").join(dir)).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != kind) {
            continue;
        }
        count += 1;
        let name = path.file_stem().unwrap().to_str().unwrap();
        let command = match name {
            _ if kind == "csv" => "inspect",
            "tests" => "test",
            _ => "run",
        };
        let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
        quartile.envs(settings.iter().copied());
        let out = quartile
            .current_dir(root)
            .args([command, &format!("tests/{dir}/{name}.{kind}")])
            .output()
            .unwrap();
        let got = String::from_utf8([out.stdout, out.stderr].concat()).unwrap().replace('\\', "/");
        let expected = path.with_extension("out");
        if settings.is_empty() && std::env::var_os("BLESS").is_some() {
            std::fs::write(&expected, &got).unwrap();
        }
        let want = std::fs::read_to_string(&expected)
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\\', "/");
        // `tests.qtl` contains a failing test on purpose.
        let status_is_right =
            name == "tests" || out.status.code() == Some(if succeeds { 0 } else { 1 });
        if got != want || !status_is_right {
            wrong.push(format!(
                "{} ({}):\n{got}\n--- expected ---\n{want}",
                path.display(),
                out.status
            ));
        }
    }
    assert!(count > 0);
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn programs() {
    check("programs", "qtl", true, &[]);
}

#[test]
fn errors() {
    check("errors", "qtl", false, &[]);
}

#[test]
fn inspect() {
    check("inspect", "csv", true, &[]);
}

/// `quartile fix` has to write what is in the `.qtl` file next to the data. Its script must run as
/// it is, and with all steps switched on.
#[test]
fn fix() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fix");
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["messy", "spellings", "written", "clean"] {
        let data = format!("{name}.csv");
        std::fs::copy(root.join("tests/inspect").join(&data), dir.join(&data)).unwrap();
        let fix = || {
            let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
            let out = quartile.current_dir(&dir).args(["fix", &data]).output().unwrap();
            (out.status.success(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
        };
        let (fine, output) = fix();
        assert!(fine, "{output}");
        let made = dir.join(format!("{name}_clean.qtl"));
        if name == "clean" {
            assert!(output.contains("nothing to fix") && !made.exists(), "{output}");
            continue;
        }
        let script = std::fs::read_to_string(&made).unwrap();
        let expected = root.join(format!("tests/inspect/{name}.qtl"));
        if std::env::var_os("BLESS").is_some() {
            std::fs::write(&expected, &script).unwrap();
        }
        let want = std::fs::read_to_string(&expected).unwrap_or_default().replace("\r\n", "\n");
        assert_eq!(script, want);
        for script in [&script, &script.replace("# |>", "|>")] {
            assert_eq!(run(&dir, script, &[], &[]), (String::new(), true), "{script}");
        }
        let (fine, output) = fix();
        assert!(!fine && output.contains("exists already"), "{output}");
    }
    run(
        &dir,
        "load \"written_clean.csv\" |> select total, day, amount |> save \"a.csv\"",
        &[],
        &[],
    );
    let rows = std::fs::read_to_string(dir.join("a.csv")).unwrap();
    assert!(rows.contains("1234.5,2026-12-31,1200") && rows.contains("1000.0,2026-03-15,75"));
}

/// `--watch` has to run a script again after a change of the script or its data, also after an
/// error, and not because of what the script saves.
#[test]
fn watch() {
    use std::io::{BufRead, BufReader};
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("watch");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    let script = "load \"a.csv\" |> save \"./a.csv\"\nprint(load \"b.csv\" |> compute sum(x))";
    write("a.csv", "x\n1\n");
    write("b.csv", "x\n1\n");
    write("w.qtl", script);
    let mut child = Command::new(env!("CARGO_BIN_EXE_quartile"))
        .current_dir(&dir)
        .args(["run", "w.qtl", "--watch"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (send, lines) = std::sync::mpsc::channel();
    let out = BufReader::new(child.stdout.take().unwrap());
    let err = BufReader::new(child.stderr.take().unwrap());
    let both = send.clone();
    std::thread::spawn(move || out.lines().try_for_each(|l| send.send(l.unwrap())));
    std::thread::spawn(move || err.lines().try_for_each(|l| both.send(l.unwrap())));
    // What it prints until it waits again. The two outputs can arrive in any order.
    let wait = |want: &str| {
        let (mut all, mut found, mut waits) = (String::new(), false, false);
        while !(found && waits) {
            let line = lines
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap_or_else(|e| panic!("{e}: no {want:?} in {all:?}"));
            found |= line.contains(want);
            waits |= line.contains("waiting for changes");
            all += &(line + "\n");
        }
    };
    wait("1");
    write("b.csv", "x\n1\n41\n");
    wait("42");
    write("w.qtl", "print(nothing");
    wait("error");
    write("w.qtl", script);
    wait("42");
    write("m-1.csv", "x\n100\n");
    write("w.qtl", "print(load \"m-*.csv\" |> compute sum(x))");
    wait("100");
    write("m-2.csv", "x\n23\n");
    wait("123");
    std::fs::remove_file(dir.join("m-2.csv")).unwrap();
    wait("100");
    let more = lines.recv_timeout(std::time::Duration::from_millis(600));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(more.is_err(), "it ran without a change: {more:?}");
}

/// Scripts that are nested too deeply need an error, and not a crash. Others need to run.
#[test]
fn nested() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nested");
    std::fs::create_dir_all(&dir).unwrap();
    for (open, middle, close) in [
        ("(", "1", ")"),
        ("1 + ", "1", ""),
        ("", "1", " + 1"),
        ("abs(", "1", ")"),
        ("if true { ", "1", " } else { 2 }"),
        ("if false { 2 } else ", "{ 1 }", ""),
    ] {
        let script = |n| format!("print({}{middle}{})", open.repeat(n), close.repeat(n));
        for settings in [&[][..], INTERPRETED] {
            let (output, fine) = run(&dir, &script(400), settings, &[]);
            assert!(fine, "{open}: {output}");
            let (output, fine) = run(&dir, &script(20_000), settings, &[]);
            assert!(!fine && output.contains("1000 levels deep"), "{open}: {output}");
        }
    }
}

/// Orders with a day and a currency, for what the guides say about `latest`.
fn dated_orders(dir: &Path) {
    let orders = "id,currency,day\n1,USD,2026-01-04\n2,EUR,2026-01-02\n";
    std::fs::write(dir.join("dated.csv"), orders).unwrap();
    std::fs::write(dir.join("rates.csv"), "currency,day,rate\nUSD,2026-01-01,40.5\n").unwrap();
}

/// Every Quartile example in the guide for pandas users has to run.
#[test]
fn guide_for_pandas_users() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("from-pandas");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root.join("examples/orders.csv"), dir.join("orders.csv")).unwrap();
    std::fs::write(dir.join("cities.csv"), "city,country\nLima,PE\nIstanbul,TR\n").unwrap();
    dated_orders(&dir);
    let guide = std::fs::read_to_string(root.join("docs/from-pandas.md")).unwrap();
    let guide = guide.replace("\r\n", "\n");
    let examples: Vec<&str> = guide
        .split("```quartile\n")
        .skip(1)
        .map(|part| part.split("```").next().unwrap())
        .collect();
    assert!(examples.len() > 10);
    for example in examples {
        let load = "let orders = load \"orders.csv\"\n";
        let mut script = if example.contains(load) { "" } else { load }.to_string() + example;
        if script.contains("rates.csv") {
            script = script.replace("orders.csv", "dated.csv");
        }
        std::fs::write(dir.join("example.qtl"), &script).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_quartile"))
            .args(["run".as_ref(), dir.join("example.qtl").as_os_str()])
            .output()
            .unwrap();
        assert!(out.status.success(), "{script}\n{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// In the guide for SQL users, every SQL query is followed by what it is in
/// Quartile, and has to give the same rows.
#[test]
fn guide_for_sql_users() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("from-sql");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root.join("examples/orders.csv"), dir.join("orders.csv")).unwrap();
    std::fs::copy(root.join("tests/data/guide.sqlite"), dir.join("guide.sqlite")).unwrap();
    std::fs::write(dir.join("cities.csv"), "city,country\nLima,PE\nIstanbul,TR\n").unwrap();
    dated_orders(&dir);
    let guide = std::fs::read_to_string(root.join("docs/from-sql.md")).unwrap();
    let guide = guide.replace("\r\n", "\n");
    let load = "let orders = load \"orders.csv\"\nlet cities = load \"cities.csv\"\n";
    let mut queries: Vec<&str> = Vec::new();
    let mut pairs = 0;
    for part in guide.split("```").skip(1).step_by(2) {
        if let Some(sql) = part.strip_prefix("sql\n") {
            queries = sql.split_terminator(";\n").collect();
            continue;
        }
        let Some(example) = part.strip_prefix("quartile\n") else { continue };
        let example = example.strip_prefix(load).unwrap_or(example);
        let mut script = load.to_string();
        for (i, step) in example.split_inclusive("|> show\n").enumerate() {
            script += &match step.strip_suffix("show\n") {
                Some(step) if !queries.is_empty() => format!("{step}save \"{i}.csv\"\n"),
                _ => step.to_string(),
            };
        }
        for (i, sql) in queries.iter().enumerate() {
            let sql = sql.replace('"', "\\\"");
            script += &format!("load \"guide.sqlite\" query \"{sql}\" |> save \"sql{i}.csv\"\n");
        }
        if script.contains("rates.csv") {
            script = script.replace("orders.csv", "dated.csv");
        }
        let (output, fine) = run(&dir, &script, &[], &[]);
        assert!(fine, "{script}\n{output}");
        for (i, sql) in queries.drain(..).enumerate() {
            // Without `order by`, the order means nothing.
            let rows = |name: String| {
                let text = std::fs::read_to_string(dir.join(name)).unwrap();
                let mut rows: Vec<String> = text.lines().map(str::to_string).collect();
                if !sql.contains("limit") {
                    rows[1..].sort();
                }
                rows
            };
            assert_eq!(rows(format!("{i}.csv")), rows(format!("sql{i}.csv")), "{sql}");
            pairs += 1;
        }
    }
    assert!(pairs > 20, "{pairs}");
}

/// Reading a file in batches of a few rows must not change anything.
#[test]
fn in_batches() {
    for size in ["7", "100"] {
        check("programs", "qtl", true, &[("QUARTILE_BATCH", size)]);
        check("errors", "qtl", false, &[("QUARTILE_BATCH", size)]);
        check("inspect", "csv", true, &[("QUARTILE_BATCH", size)]);
    }
}

const INTERPRETED: &[(&str, &str)] = &[("QUARTILE_INTERPRET", "1")];

/// Runs a script in `dir` and returns its output, and whether it succeeded.
fn run(dir: &Path, script: &str, settings: &[(&str, &str)], arguments: &[&str]) -> (String, bool) {
    std::fs::write(dir.join("s.qtl"), script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_quartile"))
        .current_dir(dir)
        .args(["run", "s.qtl"])
        .args(arguments)
        .envs(settings.iter().copied())
        .output()
        .unwrap();
    (String::from_utf8([out.stdout, out.stderr].concat()).unwrap(), out.status.success())
}

#[test]
fn other_formats_keep_everything() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("formats");
    std::fs::create_dir_all(&dir).unwrap();
    for ending in ["parquet", "json", "jsonl", "xlsx"] {
        for file in ["people.csv", "visits.csv"] {
            std::fs::copy(root.join("tests/data").join(file), dir.join(file)).unwrap();
            for settings in [&[][..], &[("QUARTILE_BATCH", "50")]] {
                let shown = run(&dir, &format!("load \"{file}\" |> show"), settings, &[]);
                let save = format!("load \"{file}\" |> save \"t.{ending}\"");
                assert_eq!(run(&dir, &save, settings, &[]), (String::new(), true));
                let show = format!("load \"t.{ending}\" |> show");
                assert_eq!(run(&dir, &show, settings, &[]), shown);
                // Reading and writing the same file.
                let less = format!("load \"t.{ending}\" |> take 2 |> save \"t.{ending}\"");
                assert_eq!(run(&dir, &less, settings, &[]), (String::new(), true));
                let count = format!("print(load \"t.{ending}\" |> compute count())");
                assert_eq!(run(&dir, &count, settings, &[]), ("2\n".into(), true));
            }
        }
        std::fs::write(dir.join(format!("bad.{ending}")), "name,age\nAda,36\n").unwrap();
        let (output, fine) = run(&dir, &format!("load \"bad.{ending}\" |> show"), &[], &[]);
        assert!(!fine && output.contains("error[file]: cannot load"), "{output}");
    }
    let save = "table { a = [1] } |> save \"sheets.xlsx\"";
    assert_eq!(run(&dir, save, &[], &[]), (String::new(), true));
    let sheet = |name: &str| format!("load \"sheets.xlsx\" sheet \"{name}\" |> save \"a.csv\"");
    assert_eq!(run(&dir, &sheet("Sheet1"), &[], &[]), (String::new(), true));
    let (output, fine) = run(&dir, &sheet("Sheet2"), &[], &[]);
    assert!(!fine && output.contains("did you mean \"Sheet1\"?"), "{output}");
}

#[test]
fn boxes_keep_later_rows_of_the_first_forty_groups() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("boxes");
    std::fs::create_dir_all(&dir).unwrap();
    let mut csv = String::from("city,price\nA&B,100\n");
    for i in 1..=41 {
        csv += &format!("city{i},{i}\n");
    }
    csv += "A&B,5\nA&B,1\nA&B,4\nA&B,2\nA&B,3\ncity1,1.25\n";
    std::fs::write(dir.join("orders.csv"), csv).unwrap();
    let script = r#"let orders = load "orders.csv"
orders |> boxes price by city
orders |> boxes price by city to "price.svg""#;
    let (output, ok) = run(&dir, script, &[], &[]);
    assert!(ok, "{output}");
    assert!(output.contains("… 2 more groups"));
    assert!(output.contains("city39") && !output.contains("city40"));
    let svg = std::fs::read_to_string(dir.join("price.svg")).unwrap();
    assert_eq!(svg.matches(": low ").count(), 40);
    assert!(svg.contains("A&amp;B: low 1, Q1 2.25, median 3.5, Q3 4.75, high 5"));
    assert!(svg.contains("<title>A&amp;B: 100</title>"));
    assert!(svg.contains("city1: low 1, Q1 1.0625, median 1.125, Q3 1.1875, high 1.25"));
    assert!(svg.contains("2 more groups are not shown"));
}

#[test]
fn gzip_text_formats() {
    use std::io::Read;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gzip");
    std::fs::create_dir_all(&dir).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/people.csv");
    std::fs::copy(source, dir.join("people.csv")).unwrap();
    let shown = run(&dir, "load \"people.csv\" |> show", &[], &[]);
    assert!(shown.1);
    for ending in ["csv", "TSV", "json", "jsonl", "ndjson"] {
        let plain = format!("t.{ending}");
        let save = |file: &str| format!("load \"people.csv\" |> save \"{file}\"");
        assert_eq!(run(&dir, &save(&plain), &[], &[]), (String::new(), true));
        let expected = std::fs::read(dir.join(&plain)).unwrap();
        let gzip = format!("{plain}.gz");
        for settings in [&[][..], &[("QUARTILE_BATCH", "50")]] {
            assert_eq!(run(&dir, &save(&gzip), settings, &[]), (String::new(), true));
            let file = std::fs::File::open(dir.join(&gzip)).unwrap();
            let mut bytes = Vec::new();
            flate2::read::MultiGzDecoder::new(file).read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, expected, "{gzip}");
            assert_eq!(run(&dir, &format!("load \"{gzip}\" |> show"), settings, &[]), shown);
        }
    }
}

/// Parquet files say much about their columns, and not all of them are read.
#[test]
fn many_parquet_files() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("many");
    std::fs::create_dir_all(&dir).unwrap();
    let save = "
        let a = table { n = [1, missing, 3], x = [1.5, missing, 2.5], t = [missing, \"b\", \"c\"] }
        a |> save \"p-1.parquet\"
        table { x = [7, 8], n = [4, 5], u = [true, false], t = [\"d\", \"e\"] } |> save \"p-2.parquet\"
        a |> where (n ?? 0) == 1 |> derive x = sqrt(0.0 - 1.0) |> save \"p-3.parquet\"";
    let (message, ok) = run(&dir, save, &[], &[]);
    assert!(ok, "{message}");
    for script in [
        "load \"p-*.parquet\" |> show",
        "load \"p-*.parquet\" |> drop missing |> show",
        "load \"p-*.parquet\" |> group n { all = sum(x ?? 0.0) / count() } |> sort n |> show",
        "load \"p-*.parquet\" |> where (t ?? \"\") != \"b\" |> save \"out.csv\"\nload \"p-*.parquet\" |> summarize { n = count() } |> show",
    ] {
        let whole = run(&dir, script, &[], &[]);
        assert!(whole.1, "{}", whole.0);
        for settings in [&[("QUARTILE_BATCH", "2")][..], INTERPRETED] {
            assert_eq!(run(&dir, script, settings, &[]), whole, "{script}");
        }
    }
}

/// A Parquet file has no list of its texts if there are too many, and then equal ones are only
/// found for the steps that need it.
#[test]
fn many_different_texts() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("texts");
    std::fs::create_dir_all(&dir).unwrap();
    let long = "-".repeat(90);
    let code = |i: usize| format!("{}{long}", i * 7919 % 20_000);
    let rows = (0..40_000).map(|i| {
        let other = if i % 9 == 0 { String::new() } else { code(i * 3 % 30_011) };
        format!("{i},{},{other},{}\n", code(i), i % 7)
    });
    let csv = "id,a,b,n\n".to_string() + &rows.collect::<String>();
    std::fs::write(dir.join("t.csv"), csv).unwrap();
    let (message, ok) = run(&dir, "load \"t.csv\" |> save \"t.parquet\"", &[], &[]);
    assert!(ok, "{message}");
    for steps in [
        "print(t |> where contains(a, \"123\") |> compute count())",
        "print(t |> drop missing b |> where a == b |> compute count())",
        "print(t |> where (b ?? a) == a |> compute distinct(a))",
        "print(t |> compute distinct(a), t |> compute distinct(a + \"!\"), t |> compute max(a))",
        "t |> group a { n = count(), b = first(b ?? a) } |> sort -n, a |> save \"out.csv\"",
        "t |> where n < 2 |> distinct a |> sort a |> save \"out.csv\"",
        "let u = t |> where n == 1 |> derive m = n * 2 |> select a, m |> distinct
         t |> left_join u on a |> group m { n = count(), d = distinct(a) } |> show",
        "t |> window a { before = previous(b) } |> sort id |> save \"out.csv\"",
        "t |> unpivot a, b to name, code |> group code { n = count() } |> sort -n, code |> show",
        "t |> describe a, b |> show",
        "t |> expect a is unique",
    ] {
        let of = |file: &str, settings: &[(&str, &str)]| {
            let _ = std::fs::remove_file(dir.join("out.csv"));
            let result = run(&dir, &format!("let t = load \"{file}\"\n{steps}"), settings, &[]);
            (result, std::fs::read(dir.join("out.csv")).ok())
        };
        let expected = of("t.csv", &[]);
        assert_eq!(expected.0.1, !steps.contains("is unique"), "{steps}: {}", expected.0.0);
        for settings in [&[][..], &[("QUARTILE_BATCH", "9000")], INTERPRETED] {
            assert!(of("t.parquet", settings) == expected, "{steps}: {:?}", expected.0);
        }
    }
}

/// The rows that break a rule go to a file, and `--rules` counts what was looked at.
#[test]
fn rows_that_break_a_rule_are_saved() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("wrong");
    std::fs::create_dir_all(&dir).unwrap();
    let row = |i: usize| match i % 700 {
        5 => format!("{i},Lma,2\n"),
        6 => format!("{i},,2\n"),
        // The number of the next row.
        7 => format!("{},Oslo,0\n", i + 1),
        _ => format!("{i},Oslo,3\n"),
    };
    let file = |keep: &dyn Fn(&usize) -> bool| {
        "id,city,n\n".to_string() + &(0..3000).filter(keep).map(row).collect::<String>()
    };
    std::fs::write(dir.join("t.csv"), file(&|_| true)).unwrap();
    std::fs::write(dir.join("c.csv"), "city\nOslo\nLima\n").unwrap();
    let wrong = |lines: &[usize]| file(&|i| lines.contains(&(i % 700)));
    for (rules, rows, lines) in [
        ("city is not missing", "3000", &[6][..]),
        ("n > 0, id >= 0", "3000", &[7]),
        ("city in c, n > 0", "2995", &[5, 7]),
        ("n > 0, id is unique", "3000", &[7, 8]),
        ("n >= 0", "3000", &[]),
    ] {
        let clean = if rows == "2995" { "|> drop missing city " } else { "" };
        let script = format!(
            "let c = load \"c.csv\"
            load \"t.csv\" {clean}|> expect {rules} else save \"wrong.csv\" |> save \"good.csv\""
        );
        for settings in [&[][..], &[("QUARTILE_BATCH", "1000")], INTERPRETED] {
            for name in ["wrong.csv", "good.csv"] {
                let _ = std::fs::remove_file(dir.join(name));
            }
            let (message, ok) = run(&dir, &script, settings, &["--rules"]);
            assert_eq!(ok, lines.is_empty(), "{message}");
            assert_eq!(dir.join("good.csv").exists(), ok);
            let saved = std::fs::read_to_string(dir.join("wrong.csv")).unwrap();
            assert_eq!(saved, wrong(lines), "{rules}");
            assert!(message.contains(&format!("  {rows}  ")), "{message}");
        }
    }
    let script = "print(1)
        load \"t.csv\" |> expect n > 5 |> show
        load \"t.csv\" |> expect n > 6 |> show";
    let (message, _) = run(&dir, script, &[], &["--rules"]);
    assert!(message.contains("n > 6  line 3               0  not reached"), "{message}");
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn gzip_checks_every_member() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gzip-members");
    std::fs::create_dir_all(&dir).unwrap();
    let mut data = [gzip(b"x\n1\n"), gzip(b"2\n")].concat();
    let load = |bytes: &[u8]| {
        std::fs::write(dir.join("parts.csv.GZ"), bytes).unwrap();
        run(&dir, "print(load \"parts.csv.GZ\" |> compute count())", &[], &[])
    };
    assert_eq!(load(&data), ("2\n".into(), true));
    let crc = data.len() - 8;
    data[crc] ^= 1;
    for bad in [&data[..crc], &data, b"plain text"] {
        let (output, ok) = load(bad);
        assert!(!ok && output.contains("gzip") && output.contains("parts.csv.GZ"), "{output}");
    }
}

#[test]
fn gzip_failed_save_keeps_existing_file() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gzip-save");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("input.csv"), "x\n1\n").unwrap();
    let output = dir.join("out.csv.gz");
    let unfinished = dir.join("out.csv.gz.unfinished");
    std::fs::write(&output, "original").unwrap();
    std::fs::write(&unfinished, "in use").unwrap();
    for settings in [&[][..], &[("QUARTILE_BATCH", "7")]] {
        let script = r#"load "input.csv" |> save "out.csv.gz""#;
        let (message, ok) = run(&dir, script, settings, &[]);
        assert!(!ok && message.contains("cannot save"), "{message}");
        assert_eq!(std::fs::read(&output).unwrap(), b"original");
        assert_eq!(std::fs::read(&unfinished).unwrap(), b"in use");
    }
}

#[test]
fn programs_that_need_no_installation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("standalone");
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["orders.qtl", "orders.csv"] {
        std::fs::copy(root.join("examples").join(file), dir.join(file)).unwrap();
    }
    let quartile = Path::new(env!("CARGO_BIN_EXE_quartile"));
    let output = |program: &Path, arguments: &[&str]| {
        let out = Command::new(program).current_dir(&dir).args(arguments).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        (text.replace("\r\n", "\n"), out.status.success())
    };
    let first = dir.join("orders").with_extension(std::env::consts::EXE_EXTENSION);
    let second = dir.join("again").with_extension(std::env::consts::EXE_EXTENSION);
    let made = output(quartile, &["build", "orders.qtl"]);
    assert!(made.1, "{}", made.0);
    let expected = output(quartile, &["run", "orders.qtl"]);
    assert!(expected.1);
    assert_eq!(output(&first, &[]), expected);
    // A program that was made this way can be the base of another one.
    let base = first.to_str().unwrap();
    let made = output(quartile, &["build", "orders.qtl", "--base", base, "--out", "again"]);
    assert!(made.1, "{}", made.0);
    assert_eq!(output(&second, &[]), expected);
    assert_eq!(std::fs::metadata(&first).unwrap().len(), std::fs::metadata(&second).unwrap().len());
    let (text, fine) = output(quartile, &["build", "orders.qtl", "--base", "orders.csv"]);
    assert!(!fine && text.contains("is not a copy of Quartile"), "{text}");
    // Functions from other files go along.
    std::fs::write(dir.join("parts.qtl"), "fn twice(x: int) -> int { x * 2 }").unwrap();
    std::fs::write(dir.join("main.qtl"), "import twice from \"parts.qtl\"\nprint(twice(4))")
        .unwrap();
    let made = output(quartile, &["build", "main.qtl", "--out", "again"]);
    assert!(made.1, "{}", made.0);
    std::fs::remove_file(dir.join("parts.qtl")).unwrap();
    assert_eq!(output(&second, &[]), ("8\n".into(), true));
}

#[test]
fn tables_come_in_and_out_by_option() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("options");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.csv"), "x\n1\n2\n").unwrap();
    let options = ["--let", "t=a.csv", "--result", "out.csv"];
    assert_eq!(run(&dir, "t |> where x > 1", &[], &options), (String::new(), true));
    assert_eq!(std::fs::read_to_string(dir.join("out.csv")).unwrap(), "x\n2\n");
    let (output, fine) = run(&dir, "t |> show", &[], &["--let", "t=none.csv"]);
    assert!(!fine && output.contains("there is no file at"), "{output}");
}

#[test]
fn the_gallery_works() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gallery");
    let (_, quartile) = workshop("gallery");
    let mut count = 0;
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "qtl") {
            for command in ["test", "run"] {
                let (output, fine) = quartile(&[command, path.to_str().unwrap()]);
                assert!(fine, "{}: {output}", path.display());
            }
            count += 1;
        }
    }
    assert!(count >= 6);
}

/// A folder of its own with files from `examples`, and a way to run Quartile in it.
fn workshop(name: &str) -> (std::path::PathBuf, impl Fn(&[&str]) -> (String, bool)) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["report.qtl", "orders.csv"] {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(file);
        std::fs::copy(from, dir.join(file)).unwrap();
    }
    let here = dir.clone();
    let quartile = move |arguments: &[&str]| {
        let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
        let out = quartile.current_dir(&here).args(arguments).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        (text.replace("\r\n", "\n"), out.status.success())
    };
    (dir, quartile)
}

#[test]
fn reports_hold_what_a_script_shows() {
    let (dir, quartile) = workshop("report");
    assert_eq!(quartile(&["report", "report.qtl"]), ("made report.html\n".into(), true));
    let page = std::fs::read_to_string(dir.join("report.html")).unwrap();
    for part in [
        "<title>How the shop is doing</title>",
        "<h1>How the shop is doing</h1>",
        "<p>There were 8 orders, worth 229.5 in total.</p>",
        "<title>Nairobi: 83.8</title>",
        "<th class=\"n\">coffee</th>",
        "<td class=\"n\"><i>missing</i></td>",
        "print(&quot;## Cities&quot;)",
    ] {
        assert!(page.contains(part), "{part} is not in\n{page}");
    }
    assert_eq!(page.matches("<svg").count(), 2);
    assert!(!page.contains("<script"));

    std::fs::write(dir.join("unsafe.csv"), "a <b>\n<script>alert(1)</script>\n").unwrap();
    let script = "load \"unsafe.csv\" |> show\nprint(\"<img src=x>\")";
    std::fs::write(dir.join("unsafe.qtl"), script).unwrap();
    assert!(quartile(&["report", "unsafe.qtl", "--no-script"]).1);
    let page = std::fs::read_to_string(dir.join("unsafe.html")).unwrap();
    assert!(page.contains("<h1>unsafe</h1>") && page.contains("&lt;script&gt;alert"));
    assert!(!page.contains("<script") && !page.contains("<img") && !page.contains("<details"));

    std::fs::write(dir.join("quiet.qtl"), "let a = 1").unwrap();
    let (text, fine) = quartile(&["report", "quiet.qtl"]);
    assert!(!fine && text.contains("shows nothing"), "{text}");
}

#[test]
fn schemas_stand_in_for_data() {
    let (dir, quartile) = workshop("schema");
    let with = ["report.qtl", "--schema", "report.schema"];
    let all = |command| [&[command], &with[..]].concat();
    assert_eq!(quartile(&["schema", "report.qtl"]), ("made report.schema\n".into(), true));
    let first = std::fs::read_to_string(dir.join("report.schema")).unwrap();
    assert!(first.contains("    product: str in [\"coffee\", \"tea\"]\n    price: float\n"));
    assert!(quartile(&all("run")).1);

    // Without the data, mistakes are found just the same.
    let data = std::fs::read_to_string(dir.join("orders.csv")).unwrap();
    std::fs::remove_file(dir.join("orders.csv")).unwrap();
    assert!(!quartile(&["check", "report.qtl"]).1);
    assert_eq!(quartile(&all("check")), ("report.qtl is fine\n".into(), true));
    let careful = first.replace("price: float", "price: float?");
    std::fs::write(dir.join("careful.schema"), careful).unwrap();
    let (text, fine) = quartile(&["check", "report.qtl", "--schema", "careful.schema"]);
    assert!(!fine && text.contains("`price` may be missing here"), "{text}");
    let (text, fine) = quartile(&all("run"));
    assert!(!fine && text.contains("there is no file at"), "{text}");

    // Data that became different stops a run.
    let other = data.replace("quantity", "amount").replace("4.50", "");
    std::fs::write(dir.join("orders.csv"), other).unwrap();
    let (text, fine) = quartile(&all("run"));
    assert!(!fine && text.contains("\"orders.csv\" is not as the schema file says"), "{text}");
    assert!(text.contains("`price` should never be missing, but it is in 1 of 8 rows"), "{text}");
    assert!(text.contains("there is no column `quantity`"), "{text}");
}

/// The web page interprets scripts, and must agree with compiled code.
#[test]
fn programs_interpreted() {
    check("programs", "qtl", true, INTERPRETED);
}

/// What `--watch` keeps from one run to the next does not change a result.
#[test]
fn kept_steps_give_the_same() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("kept");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let keep = [("QUARTILE_KEEP", dir.to_str().unwrap()), ("QUARTILE_KEEP_ALL", "1")];
    for _ in 0..2 {
        check("programs", "qtl", true, &keep);
        check("programs", "qtl", true, &[keep[0], keep[1], ("QUARTILE_BATCH", "50")]);
        check("errors", "qtl", false, &keep);
    }
    assert!(std::fs::read_dir(&dir).unwrap().count() > 50);
}

#[test]
fn errors_interpreted() {
    check("errors", "qtl", false, INTERPRETED);
}

/// Answers requests like a web server, and counts how many files it sent.
fn serve(sent: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> String {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let request: Vec<String> =
                lines.map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let Some(path) = request.first().and_then(|l| l.split(' ').nth(1)) else { continue };
            let same = request.iter().any(|l| l.to_lowercase() == "if-none-match: \"one\"");
            let (status, kind, body) = match path {
                "/cities.csv" if same => ("304 Not Modified", "text/csv", ""),
                "/cities.csv" => ("200 OK", "text/csv", "city,people\nLima,10\nOslo,1\n"),
                "/api?all" => ("200 OK", "application/json", "[{\"city\": \"Lima\"}]"),
                "/cities.jsonl.gz" => ("200 OK", "application/gzip", ""),
                "/page.csv" => ("200 OK", "text/html", "<html></html>"),
                "/short.csv" => ("200 OK", "text/csv", "city\nLi"),
                "/secret.csv" => ("403 Forbidden", "text/html", ""),
                _ => ("404 Not Found", "text/html", ""),
            };
            if status == "200 OK" {
                sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let body = match path {
                "/cities.jsonl.gz" => gzip(b"{\"city\": \"Quito\"}\n"),
                _ => body.as_bytes().to_vec(),
            };
            let length = body.len() + if path == "/short.csv" { 5 } else { 0 };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nETag: \"one\"\r\n\
                 Content-Length: {length}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    address
}

#[test]
fn two_files_are_compared() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("diff");
    std::fs::create_dir_all(&dir).unwrap();
    let files = [
        ("old.csv", "id,city,price,fax\n1,Lima,4,a1\n2,Lima,5,a2\n3,Osaka,6,a3\n"),
        ("new.csv", "id,city,price,phone,note\n2,Lima,5.5,a2,\n1,Lima,4,a1,x\n4,Perth,,a4,\n"),
        ("turned.csv", "id,city,price,fax\n3,Osaka,6,a3\n2,Lima,5,a2\n1,Lima,4,a1\n"),
        ("twice.csv", "city\nLima\nLima\n"),
        ("once.csv", "city\nLima\n"),
        ("gap.json", "[{\"id\": 1, \"a\": null}, {\"id\": 2, \"a\": \"x\"}]"),
        ("empty.json", "[{\"id\": 1, \"a\": \"\"}, {\"id\": 2, \"a\": \"x\"}]"),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(root.join("tests/data/shop.sqlite"), dir.join("shop.sqlite")).unwrap();
    let diff = |args: &[&str]| {
        let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
        let out = quartile.current_dir(&dir).arg("diff").args(args).output().unwrap();
        (String::from_utf8([out.stdout, out.stderr].concat()).unwrap(), out.status.code().unwrap())
    };
    let expected = "\
old.csv → new.csv
3 → 3 rows, 4 → 5 columns

Columns:
  `fax` is now `phone`
  added `note`: str?
  `price` was int and is now float?

Rows, matched by `id`:
  1 added, 1 removed, 1 changed, 1 the same

Changed: `price` in 1
  id  column  old  new
  ────────────────────
  2   price   5.0  5.5

Added:
  id  city     price  phone  note
  ──────────────────────────────────
   4  Perth  missing  a4     missing

Removed:
  id  city   price  fax
  ─────────────────────
   3  Osaka      6  a3
";
    assert_eq!(diff(&["old.csv", "new.csv"]), (expected.to_string(), 1));
    for (args, message, code) in [
        (&["old.csv", "old.csv"][..], "Nothing is different.", 0),
        (&["old.csv", "turned.csv"], "The rows are the same, in another order.", 0),
        (&["twice.csv", "once.csv"], "\n  1 removed, 1 the same\n", 1),
        (&["old.csv", "new.csv", "--by", "city"], "Lima is in several rows of old.csv", 2),
        (&["old.csv", "new.csv", "--by", "idd"], "did you mean `id`?", 2),
        (&["old.csv", "no.csv"], "there is no file", 2),
        (&["gap.json", "empty.json"], "missing  \"\"\n", 1),
        (&["shop.sqlite", "shop.sqlite", "stock"], "Nothing is different.", 0),
        (&["shop.sqlite", "once.csv", "City names"], "1 removed, 1 the same", 1),
    ] {
        let (output, got) = diff(args);
        assert!(output.contains(message) && got == code, "{args:?}: {output}");
    }
}

/// Needs a server: `QUARTILE_POSTGRES` is its address, and `PGPASSWORD` the password.
#[test]
fn tables_come_from_postgres() {
    let Ok(server) = std::env::var("QUARTILE_POSTGRES") else { return };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("postgres");
    std::fs::create_dir_all(&dir).unwrap();
    let run = |part: &str| {
        let script = format!("load \"{server}\" {part} |> show\n");
        std::fs::write(dir.join("s.qtl"), script).unwrap();
        let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
        let out = quartile.arg("run").arg(dir.join("s.qtl")).output().unwrap();
        (String::from_utf8([out.stdout, out.stderr].concat()).unwrap(), out.status.success())
    };
    let values = "query \"select * from (values
        (1, 2.50, true, date '2026-02-03', timestamptz '2026-02-03 10:00+03', e'a\\\\tb\\\\\\\\'),
        (2, null, null, null, null, null)) as t (id, price, paid, day, at, name);\"";
    let expected = "\
id    price  paid     day         at                   name
──────────────────────────────────────────────────────────────
 1      2.5  true     2026-02-03  2026-02-03 07:00:00  a\\tb\\
 2  missing  missing  missing     missing              missing

";
    assert_eq!(run(values), (expected.to_string(), true));
    for (part, message) in [
        ("query \"create table a (b int)\"", "error"),
        ("query \"select 1 as a; select 2 as a\"", "write one query, not several"),
        ("table \"no such table\"", "there is no table \"no such table\""),
        ("query \"select 1 / (3 - a) as b from generate_series(1, 3) a\"", "division by zero"),
    ] {
        let (output, fine) = run(part);
        assert!(!fine && output.contains(message), "{output}");
    }
}

#[test]
fn files_come_from_web_addresses() {
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let address = serve(sent.clone());
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("web");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = |command: &str, script: &str| {
        std::fs::write(dir.join("s.qtl"), script.replace("HERE", &address)).unwrap();
        let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
        quartile.env("QUARTILE_CACHE", dir.join("copies")).env("NO_PROXY", "127.0.0.1");
        let out = quartile.arg(command).arg(dir.join("s.qtl")).output().unwrap();
        (String::from_utf8([out.stdout, out.stderr].concat()).unwrap(), out.status.success())
    };
    let count = || sent.load(std::sync::atomic::Ordering::SeqCst);

    let cities = "print(load \"HERE/cities.csv\" |> compute sum(people))";
    for _ in 0..3 {
        assert_eq!(run("run", cities), ("11\n".into(), true));
    }
    assert_eq!(count(), 1, "a file that did not change is not sent again");
    let (output, fine) = run("run", "load \"HERE/api?all\" |> show");
    assert!(fine && output.contains("Lima"), "{output}");
    let (output, fine) = run("run", "load \"HERE/cities.jsonl.gz\" |> show");
    assert!(fine && output.contains("Quito"), "{output}");

    for (script, message) in [
        ("load \"HERE/none.csv\" |> show", "there is no file at this address"),
        ("load \"HERE/secret.csv\" |> show", "does not let everyone read this file"),
        ("load \"HERE/page.csv\" |> show", "this is the address of a web page"),
        ("load \"HERE/short.csv\" |> show", "the download did not finish"),
        ("load \"http://127.0.0.1:1/a.csv\" |> show", "cannot reach 127.0.0.1:1"),
        ("load \"HERE/cities.csv\" |> save \"HERE/b.csv\"", "can only be saved to a file"),
    ] {
        let (output, fine) = run("run", script);
        assert!(!fine && output.contains(message), "{message} is not in {output}");
    }
    let left = std::fs::read_dir(dir.join("copies")).unwrap().count();
    assert_eq!(left, 6, "three copies and their notes");
}

/// A calculation without an answer is a missing value, also in a file.
#[test]
fn no_answers_are_saved() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no_answer");
    std::fs::create_dir_all(&dir).unwrap();
    for ending in ["parquet", "csv", "json", "jsonl", "xlsx"] {
        let save =
            format!("table {{ n = [4.0, -1.0] }} |> derive r = sqrt(n) |> save \"r.{ending}\"");
        assert_eq!(run(&dir, &save, &[], &[]), (String::new(), true), "{ending}");
        let load = format!("print(load \"r.{ending}\" |> where r is missing |> compute sum(n))");
        let (out, ok) = run(&dir, &load, &[], &[]);
        assert!(ok && out.trim().parse() == Ok(-1.0), "{ending}: {out}");
    }
}

/// A broken rule leaves the files alone that come after it, also in batches.
#[test]
fn rules_come_before_files() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rules");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.csv"), "id,city\n1,Lima\n2,Oslo\n3,Lima\n4,Rome\n5,Lima\n1,Oslo\n")
        .unwrap();
    std::fs::write(dir.join("b.csv"), "city,pop\nLima,1\nOslo,2\nOslo,3\nRome,4\n").unwrap();
    std::fs::write(dir.join("old.csv"), "old\n").unwrap();
    for settings in [&[][..], INTERPRETED, &[("QUARTILE_BATCH", "10")]] {
        for (step, message) in [
            ("expect id < 5", "row 5 (id = 5)"),
            ("expect id is unique", "id = 1 (2 rows)"),
            ("join b on city expect one", "several matches for 2 of 6 rows, such as city = Oslo"),
        ] {
            for ending in ["csv", "parquet", "jsonl", "csv.gz"] {
                for end in ["", "|> take 1 ", "|> group city { n = count() } ", "|> sort -id "] {
                    let script = format!(
                        "let b = load \"b.csv\"\nload \"a.csv\" |> {step} {end}|> save \"new.{ending}\""
                    );
                    let (output, fine) = run(&dir, &script, settings, &[]);
                    assert!(!fine && output.contains(message), "{script}\n{output}");
                    assert!(!dir.join(format!("new.{ending}")).exists(), "{script}");
                    assert!(!dir.join(format!("new.{ending}.unfinished")).exists(), "{script}");
                }
            }
            let script = format!(
                "let b = load \"b.csv\"\nload \"a.csv\" |> {step} |> select city |> save \"old.csv\""
            );
            assert!(!run(&dir, &script, settings, &[]).1);
            assert_eq!(std::fs::read_to_string(dir.join("old.csv")).unwrap(), "old\n");
        }
    }
}

/// `check` tells when a join repeats rows, and only then.
#[test]
fn notes_on_joins() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("join-notes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.csv"), "id,city\n1,Lima\n2,Lima\n3,Oslo\n").unwrap();
    std::fs::write(dir.join("b.csv"), "city,pop\nLima,1\nOslo,2\nOslo,3\n").unwrap();
    std::fs::write(dir.join("c.csv"), "city,x\nLima,1\nOslo,2\n").unwrap();
    for (script, noted) in [
        ("load \"a.csv\" |> join b on city |> show", true),
        ("load \"a.csv\" |> join b on city expect one |> show", false),
        ("load \"a.csv\" |> join c on city |> show", false),
        // One row for many is what such a join is for.
        ("c |> join b on city |> show", false),
        ("let d = b |> distinct city\nload \"a.csv\" |> join d on city |> show", false),
    ] {
        let script = format!("let b = load \"b.csv\"\nlet c = load \"c.csv\"\n{script}");
        std::fs::write(dir.join("s.qtl"), &script).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_quartile"))
            .current_dir(&dir)
            .args(["check", "s.qtl"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let notes = String::from_utf8(out.stderr).unwrap();
        assert_eq!(notes.contains("note: several rows of `b` have city = Oslo"), noted, "{script}");
    }
}

/// Types written by hand work for every kind of file, and for many files as one.
#[test]
fn types_by_hand() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("types-by-hand");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.csv"), "a,d\n1,2026-01-01\n2,2026-01-02\n").unwrap();
    std::fs::write(dir.join("m-1.csv"), "a,d\n1,2026-01-01\n").unwrap();
    std::fs::write(dir.join("m-2.csv"), "a,d\nx,2026-01-02\n").unwrap();
    for ending in ["parquet", "jsonl", "xlsx"] {
        let script = format!("load \"t.csv\" |> save \"t.{ending}\"");
        assert_eq!(run(&dir, &script, &[], &[]), (String::new(), true));
    }
    for settings in [&[][..], &[("QUARTILE_BATCH", "10")]] {
        for ending in ["csv", "parquet", "jsonl", "xlsx"] {
            let script = format!(
                "load \"t.{ending}\" with a: float?, d: datetime |> where d > @2026-01-01 |> \
                 derive b = (a ?? 0) / 4 |> select b, d |> save \"out.csv\""
            );
            assert_eq!(run(&dir, &script, settings, &[]), (String::new(), true));
            let out = std::fs::read_to_string(dir.join("out.csv")).unwrap();
            assert_eq!(out, "b,d\n0.5,2026-01-02 00:00:00\n");
        }
        let (output, fine) = run(&dir, "load \"m-*.csv\" with a: str |> show", settings, &[]);
        assert!(fine && output.contains("x  2026-01-02"), "{output}");
        let (output, fine) = run(&dir, "load \"m-*.csv\" with a: int |> show", settings, &[]);
        assert!(
            !fine && output.contains("`a` should be int, but on line 2 of m-2.csv it is \"x\"")
        );
    }
}

/// `inf` comes back from a file as it was.
#[test]
fn infinite_values_are_kept() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("infinite");
    std::fs::create_dir_all(&dir).unwrap();
    let make = "table { a = [1e308, 1.5, -1e308] } |> derive a = a * 10.0";
    for ending in ["csv", "parquet", "xlsx"] {
        let save = format!("{make} |> save \"t.{ending}\"");
        assert_eq!(run(&dir, &save, &[], &[]), (String::new(), true));
        // Excel does not say whether 15 is a whole number.
        let show = format!("load \"t.{ending}\" with a: float? |> show");
        assert_eq!(run(&dir, &show, &[], &[]), run(&dir, &format!("{make} |> show"), &[], &[]));
    }
}

#[test]
fn parts_that_cannot_fit_are_skipped() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skipped");
    std::fs::create_dir_all(&dir).unwrap();
    let save = "
        let a = table { n = [1, 2, 3], x = [1.5, missing, 2.5], t = [\"a\", \"b\", \"c\"], d = [@2026-01-01, @2026-01-02, @2026-01-03] }
        a |> save \"p-1.parquet\"
        a |> derive n = n + 10, x = (x ?? 0.0) + 10.0, t = \"z\" + t, d = d + 100 |> save \"p-2.parquet\"
        a |> derive n = n + 20, t = \"y\" + t |> drop x |> save \"p-3.parquet\"";
    let (message, ok) = run(&dir, save, &[], &[]);
    assert!(ok, "{message}");
    // A condition, and how many rows do not have to be read.
    for (condition, skipped) in [
        ("n > 10", 3),
        ("3 >= n", 6),
        ("n == 7.5", 9),
        ("n in [2, 22]", 3),
        ("n not in [2, 22]", 0),
        ("n != 2", 0),
        ("t >= \"z\"", 6),
        ("d < @2026-01-02 06:00 and n < 10", 6),
        ("n < 5 or t == \"za\"", 3),
        ("n > limit", 6),
        ("n + 0 > 100", 0),
        ("100 // n > 0 and n > 100", 0),
        ("n > 100 and 100 // (n - 2) > 0", 9),
    ] {
        let script = format!("let limit = 20\nload \"p-*.parquet\" |> where {condition} |> show");
        let whole = run(&dir, &script, &[], &[]);
        assert!(whole.1, "{}", whole.0);
        for settings in [&[("QUARTILE_BATCH", "2")][..], &[("QUARTILE_BATCH", "2"), INTERPRETED[0]]]
        {
            assert_eq!(run(&dir, &script, settings, &[]), whole, "{script}");
        }
        let (trace, _) = run(&dir, &script, &[("QUARTILE_BATCH", "2")], &["--trace"]);
        let note = format!("no other {skipped} can fit");
        assert_eq!(trace.contains("no other"), skipped > 0, "{trace}");
        assert!(skipped == 0 || trace.contains(&note), "{trace}");
    }
    // `x` is missing in all rows of the third file.
    let script = "load \"p-*.parquet\" |> drop missing x |> where x > 2.0 |> show";
    let (trace, _) = run(&dir, script, &[("QUARTILE_BATCH", "2")], &["--trace"]);
    assert!(trace.contains("no other 3 can fit"), "{trace}");
    // Errors stay: this divides by zero in rows that the second filter would leave out.
    let script = "load \"p-*.parquet\" |> derive k = 100 // (n - 2) |> where n > 100 |> show";
    for settings in [&[][..], &[("QUARTILE_BATCH", "2")]] {
        let (message, ok) = run(&dir, script, settings, &[]);
        assert!(!ok && message.contains("division by zero"), "{message}");
    }
}

#[test]
fn sorting_on_disk_is_the_same() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("on-disk");
    std::fs::create_dir_all(&dir).unwrap();
    let mut csv = String::from("i,city,x,day,ok\n");
    for i in 0..500u32 {
        let random = i.wrapping_mul(2_654_435_761) >> 20;
        let city = ["Lima", "Osaka", "İzmir", "", "lima"][random as usize % 5];
        let x = if random % 7 == 0 { String::new() } else { format!("{}", random % 50) };
        csv += &format!("{i},{city},{x},2026-01-{:02},{}\n", random % 28 + 1, random % 2 == 0);
    }
    std::fs::write(dir.join("t.csv"), csv).unwrap();
    for rest in [
        "sort city, -x |> save \"out.csv\"",
        "sort -day |> select i, day |> save \"out.csv\"",
        "sort x, ok |> where i % 3 == 0 |> derive k = i * 2 |> sort -city, k |> save \"out.csv\"",
        "sort -x, city |> take 7 |> save \"out.csv\"",
        "sort -x, city |> take 300 |> group ok { n = count(), a = first(i), b = last(i) } |> save \"out.csv\"",
        "sort city |> window city { before = previous(i) } |> save \"out.csv\"",
        "where i > 1000 |> sort city |> save \"out.csv\"",
    ] {
        let script = format!(
            "load \"t.csv\" |> {rest}\nlet s = load \"t.csv\" |> sort x, -i\ns |> take 2 |> show\nprint(s |> compute sum(i))"
        );
        let whole = (run(&dir, &script, &[], &[]), std::fs::read(dir.join("out.csv")).unwrap());
        assert!(whole.0.1, "{}", whole.0.0);
        for memory in ["1", "3000", "9KB", "1GB"] {
            let settings = [("QUARTILE_BATCH", "700"), ("QUARTILE_MEMORY", memory)];
            let other = run(&dir, &script, &settings, &[]);
            assert_eq!((other, std::fs::read(dir.join("out.csv")).unwrap()), whole, "{script}");
            let (trace, _) = run(&dir, &script, &settings, &["--trace"]);
            assert_eq!(trace.contains("rows to disk in"), memory != "1GB", "{trace}");
        }
    }
    let settings = [("QUARTILE_BATCH", "700"), ("QUARTILE_MEMORY", "1")];
    let nowhere =
        [settings[0], settings[1], ("TMPDIR", "/nowhere"), ("TEMP", "Z:\\no"), ("TMP", "Z:\\no")];
    let (message, ok) = run(&dir, "load \"t.csv\" |> sort i |> show", &nowhere, &[]);
    assert!(!ok && message.contains("cannot sort on disk"), "{message}");
}

/// Large enough for several cores, with values that take 1, 2, 4 and 8 bytes, and some that the
/// fast way of calculating leaves to the other one.
#[test]
fn results_do_not_depend_on_cores() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cores");
    std::fs::create_dir_all(&dir).unwrap();
    let mut csv = String::from("i,small,middle,large,price,exact,at,city,gap,ok\n");
    for i in 0..100_001u64 {
        let random = i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 20;
        let large = if random % 9 == 0 { (random as i64) << 10 } else { random as i64 % 90 };
        let gap = if random % 5 == 0 { String::new() } else { format!("{}.5", random % 300) };
        csv += &format!(
            "{i},{},{},{large},{}.{:02},{},2026-{:02}-11 10:{:02},c{},{gap},{}\n",
            random % 200,
            random % 60_000,
            random % 5000,
            random % 100,
            1.0 / (random % 1000 + 1) as f64,
            random % 12 + 1,
            random % 60,
            random % 700,
            random % 2 == 0
        );
    }
    std::fs::write(dir.join("t.csv"), csv).unwrap();
    assert!(run(&dir, "load \"t.csv\" |> save \"t.parquet\"", &[], &[]).1);
    let script = r#"let t = load "t.csv"
let p = load "t.parquet"
print(t |> compute sum(price))
print(t |> compute mean(exact))
print(p |> compute sum(price))
print(p |> compute max(exact))
t |> summarize { a = min(large), b = max(large), c = min(at), d = max(at), e = std(exact), f = distinct(price), g = distinct(city) } |> show
t |> where price > 100 and small != 7 |> derive x = price * 1.1 + small, y = if ok { -price } else { price / (small + 1) }, z = large * small - middle |> summarize { a = sum(x), b = mean(y), c = max(z), d = count() } |> show
t |> derive g = gap ?? price, m = (gap is missing) or price == 7.25, l = large + middle |> where not m |> sort -g, i |> take 5 |> select i, g, l, at, ok |> show
t |> group city { a = sum(price), b = std(exact), c = median(price), d = distinct(small) } |> sort city |> take 4 |> show
t |> group small, ok { a = sum(exact), n = count() } |> sort -a, small |> take 4 |> show
t |> group middle { a = sum(exact), l = last(large) } |> sort -a, middle |> take 4 |> show
t |> window city { before = previous(price), r = rank(exact) } |> where i > 99990 |> select i, before, r |> show
"#;
    let first = run(&dir, script, &[("QUARTILE_THREADS", "1")], &[]);
    assert!(first.1, "{}", first.0);
    for settings in [&[("QUARTILE_THREADS", "3")][..], &[("QUARTILE_THREADS", "8")], INTERPRETED] {
        assert_eq!(run(&dir, script, settings, &[]), first);
    }
    // Saving and loading changes nothing.
    let back = "load \"t.parquet\" |> save \"back.csv\"\nload \"t.csv\" |> save \"again.csv\"";
    assert!(run(&dir, back, &[], &[]).1);
    assert!(
        std::fs::read(dir.join("back.csv")).unwrap()
            == std::fs::read(dir.join("again.csv")).unwrap()
    );
    // One unusual value is enough, wherever it is.
    for (calculation, message) in
        [("large * 9000000000 + 1", "64"), ("price / (i - 77777)", "zero")]
    {
        let script = format!(
            "load \"t.csv\" |> derive x = {calculation} |> summarize {{ m = max(x) }} |> show"
        );
        let (text, ok) = run(&dir, &script, &[], &[]);
        assert!(!ok && text.contains(message), "{text}");
        assert_eq!(run(&dir, &script, INTERPRETED, &[]), (text, ok));
    }
}

#[test]
fn files_that_change_are_noticed() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("changing");
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["a.csv", "a.parquet"] {
        let make = format!("table {{ n = [1, 2, 3] }} |> save \"{file}\"");
        assert!(run(&dir, &make, &[], &[]).1);
        // The new file has the same size.
        let script =
            format!("let t = load \"{file}\"\nt |> derive n = 4 - n |> save \"{file}\"\nt |> show");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (message, ok) = run(&dir, &script, &[("QUARTILE_BATCH", "2")], &[]);
        assert!(!ok && message.contains("changed while the script was running"), "{message}");
    }
}

#[test]
fn columns_are_explained() {
    let (dir, quartile) = workshop("explained");
    std::fs::write(dir.join("rates.csv"), "currency,rate\nPEN,0.27\nJPY,0.007\n").unwrap();
    std::fs::write(
        dir.join("sales.csv"),
        "city,price,amount,currency,status\nLima,3.5,2,PEN,paid\nOsaka,400,1,JPY,paid\n",
    )
    .unwrap();
    let script = "let rates = load \"rates.csv\"
fn paid(t: table) -> table {
    t |> where status == \"paid\" |> rename place = city
}
let sales = paid(load \"sales.csv\")
    |> join rates on currency
    |> derive income = price * amount * rate
let total = sales |> compute sum(income)
sales
    |> group place {
        income = sum(income)
        # a comment
        n = count()
        mean = sum(income) / sum(amount)
    }
    |> derive share = income / total
    |> sort -income
    |> show
";
    std::fs::write(dir.join("e.qtl"), script).unwrap();
    let (out, ok) = quartile(&["explain", "e.qtl"]);
    assert!(ok, "{out}");
    let wanted = "show on line 18
    place: str     from \"sales.csv\": city
    income: float  from \"rates.csv\": rate; \"sales.csv\": price, amount
    n: int         from the rows of \"rates.csv\"; the rows of \"sales.csv\"
    mean: float    from \"rates.csv\": rate; \"sales.csv\": price, amount
    share: float   from \"rates.csv\": rate; \"sales.csv\": price, amount
";
    assert_eq!(out, wanted);
    let (out, ok) = quartile(&["explain", "e.qtl", "share"]);
    assert!(ok, "{out}");
    let wanted = "share: float, show on line 18
  from  \"rates.csv\": rate
        \"sales.csv\": price, amount
  line 3   where status == \"paid\"
  line 6   join rates on currency
  line 7   derive income = price * amount * rate
  line 8   let total = sales |> compute sum(income)
  line 11  group place: income = sum(income)
  line 16  derive share = income / total
  line 17  sort -income
";
    assert_eq!(out, wanted);
    let (out, _) = quartile(&["explain", "e.qtl", "place"]);
    assert!(out.contains("line 3   rename place = city\n"), "{out}");
    let (out, ok) = quartile(&["explain", "e.qtl", "shore"]);
    assert!(!ok && out.contains("did you mean `share`?"), "{out}");
    // A schema file is enough.
    assert!(quartile(&["schema", "e.qtl"]).1);
    std::fs::remove_file(dir.join("sales.csv")).unwrap();
    let (out, ok) = quartile(&["explain", "e.qtl", "total", "--schema", "e.schema"]);
    assert!(ok && out.starts_with("total: float, let total on line 8\n"), "{out}");
}

/// Pipelines on the same large file read it together, and nobody can tell from the results.
#[test]
fn pipelines_read_a_file_together() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("together");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rows: String = (0..500).map(|i| format!("{i},{},{}.5\n", i % 7, i % 90)).collect();
    std::fs::write(dir.join("t.csv"), format!("n,k,x\n{rows}")).unwrap();
    let batches = [("QUARTILE_BATCH", "300")];
    let script = "
        let t = load \"t.csv\"
        let limit = 3
        t |> group k { all = sum(x) } |> sort k |> show
        print(t |> where k < limit |> compute mean(x))
        t |> where n > 490 |> save \"some.csv\"
        print(t |> compute max(n))";
    let whole = run(&dir, script, &[], &[]);
    assert!(whole.1, "{}", whole.0);
    let some = std::fs::read(dir.join("some.csv")).unwrap();
    for settings in [&batches[..], &[batches[0], INTERPRETED[0]]] {
        std::fs::remove_file(dir.join("some.csv")).unwrap();
        assert_eq!(run(&dir, script, settings, &[]), whole);
        assert_eq!(std::fs::read(dir.join("some.csv")).unwrap(), some);
    }
    let (trace, _) = run(&dir, script, &batches, &["--trace"]);
    assert!(trace.contains("also for 3 later pipelines"), "{trace}");
    // An error waits for its turn, and what comes after it does not happen.
    let script = "
        let t = load \"t.csv\"
        print(t |> compute sum(n))
        print(t |> where k == 1 |> compute count())
        t |> derive y = 1 // (n - 400) |> group k { all = sum(y) } |> show
        t |> save \"never.csv\"";
    let whole = run(&dir, script, &[], &[]);
    assert!(!whole.1 && whole.0.contains("72") && whole.0.contains("by zero on line 5"));
    for settings in [&batches[..], &[batches[0], INTERPRETED[0]]] {
        assert_eq!(run(&dir, script, settings, &[]), whole);
    }
    let left = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name());
    let left: Vec<_> = left.filter(|n| n.to_string_lossy().starts_with("never")).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn formatting_changes_only_spaces() {
    let (dir, quartile) = workshop("formatting");
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let messy =
        std::fs::read_to_string(tests.join("format/messy.qtl")).unwrap().replace("\r\n", "\n");
    let want = tests.join("format/messy.out");
    std::fs::write(dir.join("messy.qtl"), &messy).unwrap();
    std::fs::write(dir.join("windows.qtl"), messy.replace('\n', "\r\n")).unwrap();
    let before = quartile(&["run", "messy.qtl"]);
    assert!(before.1, "{}", before.0);
    let said = quartile(&["fmt", "--check", "messy.qtl", "report.qtl"]);
    assert_eq!(said, ("messy.qtl is not formatted\n".into(), false));
    assert_eq!(std::fs::read_to_string(dir.join("messy.qtl")).unwrap(), messy);
    assert_eq!(quartile(&["fmt", "messy.qtl"]), ("formatted messy.qtl\n".into(), true));
    assert_eq!(quartile(&["run", "messy.qtl"]), before);
    let got = std::fs::read_to_string(dir.join("messy.qtl")).unwrap();
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&want, &got).unwrap();
    }
    assert_eq!(got, std::fs::read_to_string(want).unwrap().replace("\r\n", "\n"));
    // The ends of lines stay those of the file.
    assert!(quartile(&["fmt", "windows.qtl"]).1);
    assert_eq!(
        std::fs::read_to_string(dir.join("windows.qtl")).unwrap(),
        got.replace('\n', "\r\n")
    );

    assert_eq!(quartile(&["fmt", "--check", "m*.qtl"]), (String::new(), true));
    assert!(!quartile(&["fmt", "nothing*.qtl"]).1);

    // A script with a mistake stays as it is.
    std::fs::write(dir.join("half.qtl"), "let  a = (1").unwrap();
    let (said, fine) = quartile(&["fmt", "half.qtl"]);
    assert!(!fine && said.contains("half.qtl:1:"), "{said}");
    assert_eq!(std::fs::read_to_string(dir.join("half.qtl")).unwrap(), "let  a = (1");

    // Once is enough, for every script here.
    for folder in ["tests/programs", "tests/errors", "examples", "examples/gallery"] {
        for entry in std::fs::read_dir(tests.parent().unwrap().join(folder)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "qtl") {
                continue;
            }
            std::fs::copy(&path, dir.join("one.qtl")).unwrap();
            let (said, fine) = quartile(&["fmt", "one.qtl"]);
            assert!(!said.contains("bug"), "{}: {said}", path.display());
            if fine {
                assert_eq!(
                    quartile(&["fmt", "one.qtl"]),
                    (String::new(), true),
                    "{}",
                    path.display()
                );
            } else {
                assert!(folder == "tests/errors", "{}: {said}", path.display());
            }
        }
    }

    // What Quartile writes itself has this form already.
    std::fs::write(dir.join("people.csv"), "name,city\n Ann,Lima\nBo ,LIMA\nCy,Lima\nCy,Lima\n")
        .unwrap();
    let _ = std::fs::remove_file(dir.join("people_clean.qtl"));
    assert!(quartile(&["fix", "people.csv"]).1);
    assert_eq!(quartile(&["fmt", "--check", "people_clean.qtl"]), (String::new(), true));
}

#[test]
fn profiles_name_every_step() {
    let (dir, _) = workshop("profile");
    let script = "let orders = load \"orders.csv\"\norders |> where price > 3.0 |> group city { n = count() } |> sort -n |> show\n\
                  for i in 0..5 { print(orders |> compute sum(price) + i) }\norders |> save \"copy.csv\"\n";
    std::fs::write(dir.join("p.qtl"), script.replace("sum(price) + i)", "sum(price))")).unwrap();
    for batch in ["", "3"] {
        let run = |command| {
            let mut program = Command::new(env!("CARGO_BIN_EXE_quartile"));
            program.current_dir(&dir).args([command, "p.qtl"]);
            if !batch.is_empty() {
                program.env("QUARTILE_BATCH", batch);
            }
            let out = program.output().unwrap();
            assert!(out.status.success());
            (out.stdout, String::from_utf8(out.stderr).unwrap())
        };
        // The script itself does the same as always.
        let (shown, profile) = run("profile");
        assert_eq!(shown, run("run").0);
        let first = profile.find("pipeline on line 2\n").expect(&profile);
        let loop_ = profile.find("pipeline on line 3, 5 times\n").expect(&profile);
        let last = profile.find("pipeline on line 4\n").expect(&profile);
        assert!(first < loop_ && loop_ < last, "{profile}");
        for step in ["where price > 3.0: kept", "group: ", "  sort ", "  show ", "everything else"]
        {
            assert!(profile.contains(step), "{step}: {profile}");
        }
        assert!(profile.contains("\nMost time, "), "{profile}");
        // The shares are of the whole time.
        let shares = profile.lines().filter(|l| !l.starts_with("Most"));
        let shares =
            shares.filter_map(|l| l.split(" %").next()?.rsplit(' ').next()?.parse::<i32>().ok());
        let all: i32 = shares.sum();
        assert!((85..=115).contains(&all), "{all}: {profile}");
    }
}

#[test]
fn warnings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lint = |files: &[&str]| {
        let mut quartile = Command::new(env!("CARGO_BIN_EXE_quartile"));
        let out = quartile.current_dir(root).arg("lint").args(files).output().unwrap();
        (String::from_utf8(out.stderr).unwrap().replace('\\', "/"), out.status.code())
    };
    let (got, code) = lint(&["tests/lint/all.qtl"]);
    let want = root.join("tests/lint/all.out");
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&want, &got).unwrap();
    }
    assert_eq!(got, std::fs::read_to_string(want).unwrap().replace("\r\n", "\n"));
    assert_eq!(code, Some(1));
    // Each rule of the guide is there, and the other way round.
    let guide = std::fs::read_to_string(root.join("docs/guide.md")).unwrap();
    let table = guide.split("| Warning |").nth(1).unwrap().split("\n\n").next().unwrap();
    let described: Vec<&str> =
        table.lines().filter_map(|l| l.strip_prefix("| `")?.split('`').next()).collect();
    for rule in &described {
        assert!(got.contains(&format!("[{rule}]")), "{rule}");
    }
    for line in got.lines().filter(|l| l.starts_with("warning: ")) {
        let rule = line.rsplit('[').next().unwrap().trim_end_matches(']');
        assert!(described.contains(&rule), "{rule}");
    }
    // The examples are as they should be.
    let clean = lint(&["examples/*.qtl", "examples/gallery/*.qtl", "bench/*.qtl"]);
    assert_eq!(clean, (String::new(), Some(0)));
    assert_eq!(lint(&["tests/errors/nothing.qtl"]).1, Some(2));
}

#[test]
fn the_reference_has_everything() {
    let (dir, quartile) = workshop("reference");
    let list = quartile(&["functions"]).0;
    assert!(quartile(&["functions", "--out", "reference.html"]).1);
    let page = std::fs::read_to_string(dir.join("reference.html")).unwrap();
    let mut count = 0;
    for form in list.lines().filter(|l| l.starts_with("  ") && !l.starts_with("   ")) {
        let safe = form.trim().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        assert!(page.contains(&format!("<td><code>{safe}</code></td>")), "{form}");
        count += 1;
    }
    assert!(count > 100, "{count}");
    assert!(page.contains("quartile lint FILE...") && page.contains("<code>km</code>"));
}

#[test]
fn errors_have_names() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let kind = |text: &str| Some(text.strip_prefix("error[")?.split(']').next()?.to_string());
    let mut nameless = Vec::new();
    for entry in std::fs::read_dir(root.join("tests/errors")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "out") {
            let text = std::fs::read_to_string(&path).unwrap();
            if !text.lines().any(|l| kind(l).is_some()) {
                nameless.push(format!("{}: {text}", path.display()));
            }
        }
    }
    assert!(nameless.is_empty(), "add words of these to `src/errors.rs`:\n{}", nameless.join("\n"));

    // The scripts of the page do what it says: the first one fails in this way, the second works.
    let (dir, quartile) = workshop("errors");
    let page = std::fs::read_to_string(root.join("docs/errors.md")).unwrap().replace("\r\n", "\n");
    for part in page.split("\n## ").skip(1) {
        let name = part.lines().next().unwrap();
        assert_eq!(quartile(&["why", name]), (format!("{}\n", part.trim_end()), true));
        let scripts: Vec<&str> = part.split("```\n").skip(1).step_by(2).collect();
        assert_eq!(scripts.len(), if name == "memory" { 0 } else { 2 }, "{name}");
        for (i, script) in scripts.iter().enumerate() {
            std::fs::write(dir.join("one.qtl"), script).unwrap();
            let (said, fine) = quartile(&["run", "one.qtl"]);
            assert_eq!(fine, i == 1, "{name}: {said}");
            assert!(i == 1 || kind(&said).as_deref() == Some(name), "{name}: {said}");
        }
    }
    let (said, fine) = quartile(&["why", "nothing"]);
    assert!(!fine && said.contains("missing-value"), "{said}");
}

#[test]
fn names_are_found() {
    use std::io::Write;
    let ask = |script: &str| {
        let mut program = Command::new(env!("CARGO_BIN_EXE_quartile"));
        let pipe = std::process::Stdio::piped;
        program.args(["names", "x.qtl"]).stdin(pipe()).stdout(pipe()).stderr(pipe());
        let mut job = program.spawn().unwrap();
        job.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        let out = job.wait_with_output().unwrap();
        (String::from_utf8(out.stdout).unwrap(), out.status.success())
    };
    let script = "import best from \"b.qtl\"\n# \u{1f600}\nlet mut a = 0\nfor i in 0..3 {\n    let a = (a) + i\n    print(a)\n}\n\
                  a = 2\nlet t = table { a = [1] }\nt |> join t on a |> best(a) |> show\n";
    let (json, fine) = ask(script);
    assert!(fine);
    let units: Vec<u16> = script.encode_utf16().collect();
    let mut seen = Vec::new();
    for item in json.trim().trim_matches(['[', ']']).split("},{") {
        let (_, places) = item.split_once("\"places\":[[").unwrap();
        let places = places.split("]]").next().unwrap().split("],[").map(|p| {
            let (start, end) = p.split_once(',').unwrap();
            let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
            let line = units[..start].iter().filter(|u| **u == 10).count() + 1;
            format!("{}:{line}", String::from_utf16(&units[start..end]).unwrap())
        });
        seen.push(places.collect::<Vec<_>>().join(" "));
    }
    assert_eq!(seen, ["best:1 best:10", "a:3 a:5 a:8 a:10", "i:4 i:5", "a:5 a:6", "t:9 t:10 t:10"]);
    assert!(!ask("let a = (").1);

    // The data is not read, and a long script is no problem.
    let long =
        "load \"nowhere.csv\" |> where a > 1 |> show\n".repeat(1000) + "let b = 1\nprint(b)\n";
    let started = std::time::Instant::now();
    assert!(ask(&long).0.contains("\"name\":\"b\""));
    assert!(started.elapsed().as_secs() < 5);
}
