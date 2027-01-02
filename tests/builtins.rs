//! Runs the example of every built-in function and aggregate.
//! A new built-in is tested by its own `example` and `gives`.
use std::process::Command;

/// Finds "`example` gives result" in a line of `quartile functions`.
fn example(line: &str) -> Option<(&str, &str)> {
    line.split_once('`')?.1.rsplit_once("` gives ")
}

fn quartile(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_quartile")).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn check(name: &str, lines: &[(String, String)]) {
    let file = std::env::temp_dir().join(format!("quartile-{name}-{}.qtl", std::process::id()));
    let script: Vec<&str> = lines.iter().map(|l| l.0.as_str()).collect();
    std::fs::write(&file, script.join("\n")).unwrap();
    let out = quartile(&["run", file.to_str().unwrap()]);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(out.lines().count(), lines.len());
    for (got, (script, want)) in out.lines().zip(lines) {
        assert_eq!(got, want, "for {script}");
    }
}

#[test]
fn function_examples() {
    let list = quartile(&["functions"]);
    let lines: Vec<_> = list
        .lines()
        .filter_map(example)
        .map(|(example, gives)| (format!("print({example})"), gives.to_string()))
        .collect();
    assert!(lines.len() > 20);
    check("functions", &lines);
}

#[test]
fn aggregate_examples() {
    let list = quartile(&["functions"]);
    let mut lines = Vec::new();
    let mut name = String::new();
    for line in list.lines() {
        if let Some((_, rest)) = line.split_once(" For ") {
            let (values, gives) = rest.split_once(" it gives ").unwrap();
            let column = match name.as_str() {
                "count" => "",
                "quantile" => "x, 0.25",
                _ => "x",
            };
            // A decimal point makes every example a float column.
            let values: Vec<String> = values.split(", ").map(|v| format!("{v}.0")).collect();
            let table = format!("table {{ x = [{}] }}", values.join(", "));
            lines.push((format!("print({table} |> compute {name}({column}))"), gives.to_string()));
        } else {
            name = line.trim().split('(').next().unwrap().to_string();
        }
    }
    assert!(lines.len() > 5);
    check("aggregates", &lines);
}
