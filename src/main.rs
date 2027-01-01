mod standalone;

use quartile::{Mode, Options, aggregates, functions, window};
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

const HELP: &str = "\
Quartile, a compiled language for data

  quartile run FILE [--trace]   check a script against its data, compile and run it
  quartile check FILE           only check it
  quartile test FILE            run the tests in it
  quartile build FILE           make a program of it that runs without Quartile
  quartile inspect FILE         show what is in a file and what looks wrong with it
  quartile functions            list the built-in functions, aggregates and window functions
  quartile new NAME             make a folder with an example to start from
  quartile complete FILE        for editors: reads the script up to the cursor from the input,
                                and prints what can be written there, as JSON
  quartile version              print the version

--trace            shows how many rows every step kept, and how long it took
--let NAME=FILE    gives the script a table, as `let NAME = load ...` would
--folder PATH      looks for the files of the script there, not next to it
--result FILE      saves the table that a pipeline at the end of the script gives

For `build`:

--out NAME         the name of the program
--base QUARTILE    a copy of Quartile for the system it will run on, if that is another one";

/// For programs made with `quartile build`.
const PROGRAM_HELP: &str = "\
It looks for its files next to itself. Options:

--trace            shows how many rows every step kept, and how long it took
--let NAME=FILE    gives it a table, as `let NAME = load ...` would
--folder PATH      looks for its files there
--result FILE      saves the table that a pipeline at its end gives";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let trace = args.iter().any(|a| a == "--trace");
    let mut folder = None;
    let (mut out, mut base) = (None, None);
    let (mut tables, mut result, mut rest) = (Vec::new(), None, Vec::new());
    let whole = |file: &str| {
        let file = std::path::absolute(file).unwrap_or_else(|_| file.into());
        file.to_string_lossy().into_owned()
    };
    let mut words = args.iter().map(String::as_str).filter(|a| *a != "--trace");
    while let Some(word) = words.next() {
        match word {
            "--let" => match words.next().and_then(|t| t.split_once('=')) {
                Some((name, file)) => tables.push((name.to_string(), whole(file))),
                None => {
                    eprintln!(
                        "error: `--let` needs a name and a file, such as `--let orders=orders.csv`"
                    );
                    return ExitCode::from(2);
                }
            },
            "--result" => match words.next() {
                Some(file) => result = Some(whole(file)),
                None => {
                    eprintln!("error: `--result` needs a file, such as `--result out.parquet`");
                    return ExitCode::from(2);
                }
            },
            "--folder" => match words.next() {
                Some(path) => folder = Some(whole(path)),
                None => {
                    eprintln!("error: `--folder` needs a path");
                    return ExitCode::from(2);
                }
            },
            "--out" | "--base" => match words.next() {
                Some(file) if word == "--out" => out = Some(Path::new(file)),
                Some(file) => base = Some(Path::new(file)),
                None => {
                    eprintln!("error: `{word}` needs a file");
                    return ExitCode::from(2);
                }
            },
            word => rest.push(word),
        }
    }
    let options = |mode| {
        // For testing: run without machine code, the way the web page does.
        let interpret = std::env::var_os("QUARTILE_INTERPRET").is_some();
        Options { mode, trace, interpret, tables: tables.clone(), result: result.clone() }
    };
    let program = std::env::current_exe().unwrap_or_default();
    if let Some(own) = standalone::script_in(&program) {
        if !rest.is_empty() {
            println!("{} is a program made with Quartile.\n{PROGRAM_HELP}", own.name);
            return ExitCode::from(!["help", "--help", "-h"].contains(&rest[0]) as u8 * 2);
        }
        let dir = folder.as_deref().map(Path::new).or(program.parent()).unwrap_or(Path::new(""));
        let ok = quartile::run(&own.name, &own.text, dir, options(Mode::Run));
        return if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let script = |file: &str, mode: Mode| script(file, folder.as_deref(), options(mode));
    let args = rest;
    match args[..] {
        ["run", file] => script(file, Mode::Run),
        ["check", file] => script(file, Mode::Check),
        ["test", file] => script(file, Mode::Test),
        ["build", file] => {
            if script(file, Mode::Check) != ExitCode::SUCCESS {
                return ExitCode::FAILURE;
            }
            match standalone::build(Path::new(file), base, out) {
                Ok(made) => {
                    println!("made {}", made.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        ["inspect", file] => match quartile::inspect(Path::new(file)) {
            true => ExitCode::SUCCESS,
            false => ExitCode::FAILURE,
        },
        ["functions"] => {
            list();
            ExitCode::SUCCESS
        }
        ["complete", file] => {
            let mut src = String::new();
            if std::io::stdin().read_to_string(&mut src).is_err() {
                return ExitCode::from(2);
            }
            let dir = Path::new(file).parent().unwrap_or(Path::new(""));
            println!("{}", quartile::complete(&src, dir));
            ExitCode::SUCCESS
        }
        ["new", name] => new(name),
        ["version" | "--version" | "-V"] => {
            println!("quartile {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [] | ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn script(file: &str, folder: Option<&str>, options: Options) -> ExitCode {
    let src = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read {file}: {e}");
            return ExitCode::from(2);
        }
    };
    let dir = folder.map(Path::new).or(Path::new(file).parent()).unwrap_or(Path::new(""));
    let ok = quartile::run(file, &src, dir, options);
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn list() {
    println!("Functions, for `where`, `derive` and ordinary code:\n");
    for f in functions::all() {
        let (params, ret) = f.code.signature();
        let params: Vec<String> = params.iter().map(|p| p.to_string()).collect();
        println!(
            "  {}({}) -> {ret}\n      {} `{}` gives {}",
            f.name,
            params.join(", "),
            f.about,
            f.example,
            f.gives
        );
    }
    println!("\nAggregates, for `group`, `summarize` and `compute`:\n");
    for a in aggregates::all() {
        let inputs: Vec<String> = a.kinds.iter().map(|k| k.input.to_string()).collect();
        let takes = if a.name == "count" { String::new() } else { inputs.join(" or ") };
        let example: Vec<String> = a.example.iter().map(|v| v.to_string()).collect();
        println!(
            "  {}({takes})\n      {} For {} it gives {}",
            a.name,
            a.about,
            example.join(", "),
            a.gives
        );
    }
    println!("\nWindow functions, for `window`, which can also use the aggregates:\n");
    for w in window::WINDOWS {
        println!("  {}\n      {}", w.form, w.about);
    }
}

fn new(name: &str) -> ExitCode {
    let dir = Path::new(name);
    let write = || {
        std::fs::create_dir(dir)?;
        std::fs::write(dir.join("main.qtl"), include_str!("../examples/orders.qtl"))?;
        std::fs::write(dir.join("orders.csv"), include_str!("../examples/orders.csv"))
    };
    match write() {
        Ok(()) => {
            println!("Made {name}. Try:\n  cd {name}\n  quartile run main.qtl");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: cannot make {name}: {e}");
            ExitCode::FAILURE
        }
    }
}
