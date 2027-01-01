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

/// Every Quartile example in the guide for pandas users has to run.
#[test]
fn guide_for_pandas_users() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("from-pandas");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root.join("examples/orders.csv"), dir.join("orders.csv")).unwrap();
    std::fs::write(dir.join("cities.csv"), "city,country\nLima,PE\nIstanbul,TR\n").unwrap();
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
        let script = if example.contains(load) { "" } else { load }.to_string() + example;
        std::fs::write(dir.join("example.qtl"), &script).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_quartile"))
            .args(["run".as_ref(), dir.join("example.qtl").as_os_str()])
            .output()
            .unwrap();
        assert!(out.status.success(), "{script}\n{}", String::from_utf8_lossy(&out.stderr));
    }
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
        assert!(!fine && output.contains("error: cannot load"), "{output}");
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

#[test]
fn gzip_checks_every_member() {
    use std::io::Write;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gzip-members");
    std::fs::create_dir_all(&dir).unwrap();
    let member = |bytes: &[u8]| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    };
    let mut data = [member(b"x\n1\n"), member(b"2\n")].concat();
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

#[test]
fn errors_interpreted() {
    check("errors", "qtl", false, INTERPRETED);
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
