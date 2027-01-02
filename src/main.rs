mod reference;
mod standalone;
mod watch;

use quartile::{Mode, Options, aggregates, functions, window};
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

#[global_allocator]
static MEMORY: quartile::memory::Careful = quartile::memory::Careful;

/// `println!` that does not mind if nobody reads to the end, as with `| head`.
macro_rules! say {
    ($($part:tt)*) => { quartile::host::print(&(format!($($part)*) + "\n")) };
}

const HELP: &str = "\
Quartile, a compiled language for data

  quartile run FILE [--trace]   check a script against its data, compile and run it
  quartile check FILE           only check it
  quartile profile FILE         run it, and show how long each step took and how much memory it needed
  quartile test FILE            run the tests in it
  quartile build FILE           make a program of it that runs without Quartile
  quartile report FILE          run it, and make a web page of everything it shows
  quartile explain FILE [NAME]  show which files and steps the columns of its results come from,
                                or the whole way of one column or variable
  quartile schema FILE          write down what its data files look like, for `--schema`
  quartile inspect FILE [NAME]  show what is in a file and what looks wrong with it; NAME is a
                                sheet of an Excel file or a table of a database
  quartile fix FILE [NAME]      write a script that cleans a file, for you to read and change;
                                the file itself stays as it is
  quartile fmt FILE...          give scripts the usual spaces and indents; `-` reads a script from
                                the input and prints it
  quartile lint FILE...         warn of what is allowed, but probably not meant; needs no data
  quartile diff OLD NEW [NAME]  show which rows, columns and values changed between two files;
                                ends with 1 if something did, and with 2 if it cannot tell
  quartile why NAME             explain an error by its name, such as `missing-value`
  quartile functions            list the steps, functions, aggregates and window functions; with
                                `--out reference.html`, as a web page
  quartile units                list the units of numbers, such as km and USD
  quartile new NAME             make a folder with an example to start from
  quartile jupyter              add Quartile to Jupyter, for notebooks
  quartile complete FILE        for editors: reads the script up to the cursor from the input,
                                and prints what can be written there, as JSON
  quartile names FILE           for editors: reads the script from the input, and prints where its
                                variables and functions are made and used, as JSON
  quartile version              print the version

--trace            shows how many rows every step kept, and how long it took
--rules            shows for every rule of `expect` and of joins how many rows were looked at,
                   and whether they were fine
--watch            runs it again whenever the script or its data is saved; also with `check`,
                   `test` and `report`
--let NAME=FILE    gives the script a table, as `let NAME = load ...` would
--folder PATH      looks for the files of the script there, not next to it
--result FILE      saves the table that a pipeline at the end of the script gives
--schema FILE      with `check` and `test`: uses this description and does not need the data;
                   with `run`: stops if the data is different from it

For `diff`:

--by COLUMNS       what tells the rows apart, such as `id` or `city,day`, if the guess is wrong

For `fmt`:

--check            changes nothing, names the files that would change, and ends with 1 if there
                   are any

For `report`, `schema`, `fix` and `functions`:

--out FILE         the name of what is made
--no-script        leaves the script itself out of the report

For `build`:

--out NAME         the name of the program
--base QUARTILE    a copy of Quartile for the system it will run on, if that is another one";

/// For programs made with `quartile build`.
const PROGRAM_HELP: &str = "\
It looks for its files next to itself. Options:

--trace            shows how many rows every step kept, and how long it took
--rules            shows for every rule how many rows were looked at, and whether they were fine
--let NAME=FILE    gives it a table, as `let NAME = load ...` would
--folder PATH      looks for its files there
--result FILE      saves the table that a pipeline at its end gives";

fn main() -> ExitCode {
    // The stack that the system gives is small, above all on Windows.
    let roomy = std::thread::Builder::new().stack_size(quartile::parallel::STACK);
    match roomy.spawn(start) {
        Ok(thread) => thread.join().unwrap_or(ExitCode::FAILURE),
        Err(_) => start(),
    }
}

fn start() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let trace = args.iter().any(|a| a == "--trace");
    let rules = args.iter().any(|a| a == "--rules");
    let watch = args.iter().any(|a| a == "--watch");
    let only_check = args.iter().any(|a| a == "--check");
    let no_script = args.iter().any(|a| a == "--no-script");
    let mut folder = None;
    let (mut out, mut base, mut schema) = (None, None, None);
    let mut by = None;
    let (mut tables, mut result, mut rest) = (Vec::new(), None, Vec::new());
    let whole = |file: &str| {
        if quartile::is_address(file) {
            return file.to_string();
        }
        let file = std::path::absolute(file).unwrap_or_else(|_| file.into());
        file.to_string_lossy().into_owned()
    };
    let mut words = args
        .iter()
        .map(String::as_str)
        .filter(|a| !["--trace", "--rules", "--no-script", "--watch", "--check"].contains(a));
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
            "--schema" => match words.next() {
                Some(file) => match std::fs::read_to_string(file) {
                    Ok(text) => schema = Some((file.to_string(), text)),
                    Err(e) => {
                        eprintln!("error: cannot read {file}: {e}");
                        return ExitCode::from(2);
                    }
                },
                None => {
                    eprintln!("error: `--schema` needs a file that `quartile schema` made");
                    return ExitCode::from(2);
                }
            },
            "--by" => match words.next() {
                Some(columns) => by = Some(columns),
                None => {
                    eprintln!("error: `--by` needs the names of columns, such as `--by city,day`");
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
        Options {
            mode,
            trace,
            rules,
            interpret,
            tables: tables.clone(),
            result: result.clone(),
            schema: schema.clone(),
        }
    };
    let program = std::env::current_exe().unwrap_or_default();
    if let Some(own) = standalone::script_in(&program) {
        if !rest.is_empty() {
            say!("{} is a program made with Quartile.\n{PROGRAM_HELP}", own.name);
            return ExitCode::from(!["help", "--help", "-h"].contains(&rest[0]) as u8 * 2);
        }
        let dir = folder.as_deref().map(Path::new).or(program.parent()).unwrap_or(Path::new(""));
        let _ = quartile::import::INSIDE.set(own.files);
        let ok = quartile::run(&own.name, &own.text, dir, options(Mode::Run));
        return if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    quartile::kept::clean_up();
    if watch {
        let ["run" | "check" | "test" | "report", file] = rest[..] else {
            eprintln!(
                "error: `--watch` works with `run`, `check`, `test` and `report`, such as `quartile run report.qtl --watch`"
            );
            return ExitCode::from(2);
        };
        let arguments: Vec<String> = args.iter().filter(|a| *a != "--watch").cloned().collect();
        let also: Vec<String> =
            tables.iter().map(|t| t.1.clone()).chain(schema.map(|s| s.0)).collect();
        return watch::run(&arguments, file, folder_of(file, folder.as_deref()), &also);
    }
    let script = |file: &str, mode: Mode| script(file, folder.as_deref(), options(mode));
    let args = rest;
    match args[..] {
        ["run", file] => script(file, Mode::Run),
        ["profile", file] => {
            quartile::profile::start();
            let options = Options { trace: true, ..options(Mode::Run) };
            crate::script(file, folder.as_deref(), options)
        }
        ["check", file] => script(file, Mode::Check),
        ["test", file] => script(file, Mode::Test),
        ["build", file] => {
            if script(file, Mode::Check) != ExitCode::SUCCESS {
                return ExitCode::FAILURE;
            }
            match standalone::build(Path::new(file), base, out) {
                Ok(made) => {
                    say!("made {}", made.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprint!(
                        "{}{}",
                        if e.starts_with("error") { "" } else { "error: " },
                        e.trim_end()
                    );
                    eprintln!();
                    ExitCode::FAILURE
                }
            }
        }
        ["report", file] => report(file, folder.as_deref(), out, !no_script, options(Mode::Run)),
        ["explain", file, ref column @ ..] if column.len() < 2 => {
            let Some(src) = read(file) else { return ExitCode::from(2) };
            let dir = folder_of(file, folder.as_deref());
            match quartile::explain(file, &src, dir, options(Mode::Check), column.first().copied())
            {
                true => ExitCode::SUCCESS,
                false => ExitCode::FAILURE,
            }
        }
        ["schema", file] => describe(file, folder.as_deref(), out),
        ["inspect", file, ref part @ ..] if part.len() < 2 => {
            match quartile::inspect(Path::new(file), part.first().copied()) {
                true => ExitCode::SUCCESS,
                false => ExitCode::FAILURE,
            }
        }
        ["fix", file, ref part @ ..] if part.len() < 2 => fix(file, part.first().copied(), out),
        ["diff", old, new, ref part @ ..] if part.len() < 2 => {
            match quartile::diff(old, new, part.first().copied(), by) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::FAILURE,
                Err(_) => ExitCode::from(2),
            }
        }
        ["fmt", ref files @ ..] if !files.is_empty() => format(files, only_check),
        ["lint", ref files @ ..] if !files.is_empty() => lint(files),
        ["why", kind] => match quartile::why(kind) {
            Ok(text) => {
                say!("{}", text.trim_end());
                ExitCode::SUCCESS
            }
            Err(all) => {
                eprintln!(
                    "error: there is no kind of error called {kind}; there are {}",
                    all.join(", ")
                );
                ExitCode::from(2)
            }
        },
        ["functions"] if out.is_some() => {
            let page = reference::page(HELP);
            write("", "html", out, &page)
        }
        ["functions"] => {
            list();
            ExitCode::SUCCESS
        }
        ["units"] => {
            say!("Units of numbers, for `units` and `as`:\n");
            for u in quartile::units::known() {
                let size = if u.size.is_empty() { "" } else { "= " };
                say!(
                    "{}",
                    format!("  {:<8} {:<30} {}", u.name, format!("{size}{}", u.size), u.about)
                        .trim_end()
                );
            }
            say!("\nMake others at the start of a script, such as `unit crate = 24 bottle`.");
            ExitCode::SUCCESS
        }
        ["complete", file] => {
            let mut src = String::new();
            if std::io::stdin().read_to_string(&mut src).is_err() {
                return ExitCode::from(2);
            }
            let dir = Path::new(file).parent().unwrap_or(Path::new(""));
            say!("{}", quartile::complete(&src, dir));
            ExitCode::SUCCESS
        }
        ["names", file] => {
            let mut src = String::new();
            if std::io::stdin().read_to_string(&mut src).is_err() {
                return ExitCode::from(2);
            }
            match quartile::names(file, &src) {
                Ok(json) => {
                    say!("{json}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprint!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        ["jupyter"] => match quartile::jupyter::install(&program) {
            Ok(dir) => {
                say!(
                    "Jupyter now has Quartile, see {}\nStart Jupyter and choose Quartile for a new notebook.",
                    dir.display()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: cannot tell Jupyter about Quartile: {e}");
                ExitCode::FAILURE
            }
        },
        // Jupyter starts this.
        ["jupyter", connection] => match quartile::jupyter::serve(Path::new(connection)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        ["new", name] => new(name),
        ["version" | "--version" | "-V"] => {
            say!("quartile {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [] | ["help" | "--help" | "-h"] => {
            say!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn report(
    file: &str,
    folder: Option<&str>,
    out: Option<&Path>,
    with_script: bool,
    options: Options,
) -> ExitCode {
    let Some(src) = read(file) else { return ExitCode::from(2) };
    let Ok(page) = quartile::report(file, &src, folder_of(file, folder), options, with_script)
    else {
        return ExitCode::FAILURE;
    };
    let Some(page) = page else {
        eprintln!(
            "error: {file} shows nothing, so there is no report\n  = help: end a pipeline with `|> show` or a chart such as `|> bars price by city`"
        );
        return ExitCode::FAILURE;
    };
    write(file, "html", out, &page)
}

/// Writes the script of `quartile fix`, next to the data unless `out` says where.
fn fix(file: &str, part: Option<&str>, out: Option<&Path>) -> ExitCode {
    let address = quartile::is_address(file);
    // An address can end with a question and more.
    let path = if address { file.split(['?', '#']).next().unwrap() } else { file };
    let whole = Path::new(path).file_name().unwrap_or_default().to_string_lossy().into_owned();
    let gz = whole.len() > 3 && whole.to_lowercase().ends_with(".gz");
    let plain = Path::new(if gz { &whole[..whole.len() - 3] } else { &whole });
    let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
    let ending = plain.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let ending = match ending.as_str() {
        "csv" | "tsv" | "json" | "jsonl" | "ndjson" | "parquet" | "pq" if gz => ending + ".gz",
        "csv" | "tsv" | "json" | "jsonl" | "ndjson" | "parquet" | "pq" => ending,
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => "xlsx".into(),
        _ => "csv".into(),
    };
    let mut name = match part {
        Some(part) => format!("{stem}_{part}_clean"),
        None => format!("{stem}_clean"),
    };
    name.retain(|c| c.is_alphanumeric() || "-_.".contains(c));

    let beside = Path::new(file).parent().filter(|_| !address).unwrap_or(Path::new(""));
    let script = match out {
        Some(out) => out.to_path_buf(),
        None => beside.join(format!("{name}.qtl")),
    };
    let to = format!("{name}.{ending}");
    let folder = |p: &Path| std::path::absolute(p).ok();
    let load = if address {
        file.to_string()
    } else if folder(&script.with_file_name("x")) == folder(&beside.join("x")) {
        whole.clone()
    } else {
        std::path::absolute(file).unwrap_or_else(|_| file.into()).to_string_lossy().into_owned()
    };
    let Ok(fixed) = quartile::fix(Path::new(file), part, &load, &to) else {
        return ExitCode::FAILURE;
    };
    if fixed.on + fixed.ask == 0 {
        say!("{file} looks fine, so there is nothing to fix");
        return ExitCode::SUCCESS;
    }
    // The user may have changed an earlier one.
    let made = std::fs::File::create_new(&script)
        .and_then(|mut f| std::io::Write::write_all(&mut f, fixed.script.as_bytes()));
    if let Err(e) = made {
        match e.kind() {
            std::io::ErrorKind::AlreadyExists => eprintln!(
                "error: {} exists already, and it may have your changes\n  = help: remove it, or give another name with `--out`",
                script.display()
            ),
            _ => eprintln!("error: cannot write {}: {e}", script.display()),
        }
        return ExitCode::FAILURE;
    }
    let count = |n: usize| if n == 1 { "1 fix".to_string() } else { format!("{n} fixes") };
    say!("made {}", script.display());
    say!("  {} switched on, {} for you to decide", count(fixed.on), fixed.ask);
    say!("Read it, and then run it: quartile run {}", script.display());
    ExitCode::SUCCESS
}

fn describe(file: &str, folder: Option<&str>, out: Option<&Path>) -> ExitCode {
    let Some(src) = read(file) else { return ExitCode::from(2) };
    match quartile::describe(file, &src, folder_of(file, folder)) {
        Some(schema) => write(file, "schema", out, &schema),
        None => ExitCode::FAILURE,
    }
}

fn read(file: &str) -> Option<String> {
    let src = std::fs::read_to_string(file);
    src.inspect_err(|e| eprintln!("error: cannot read {file}: {e}")).ok()
}

/// The files that were named, also with `*`. Says which ones are not there.
fn named(files: &[&str]) -> (Vec<String>, bool) {
    let (mut all, mut fine) = (Vec::new(), true);
    for file in files {
        let mut found = quartile::named(file);
        if found.is_empty() {
            eprintln!("error: there is no file {file}");
            fine = false;
        }
        all.append(&mut found);
    }
    (all, fine)
}

/// Ends with 1 if there are warnings, and with 2 if it could not look.
fn lint(files: &[&str]) -> ExitCode {
    let (all, fine) = named(files);
    let (mut warned, mut failed) = (false, !fine);
    for file in &all {
        match read(file).map(|src| quartile::lint(file, &src)) {
            Some(Ok(found)) => {
                warned |= !found.is_empty();
                found.iter().for_each(|w| eprintln!("{w}"));
            }
            Some(Err(e)) => {
                eprint!("{e}");
                failed = true;
            }
            None => failed = true,
        }
    }
    ExitCode::from(if failed { 2 } else { warned as u8 })
}

fn format(files: &[&str], only_check: bool) -> ExitCode {
    let (all, fine) = named(files);
    let (mut changed, mut failed) = (false, !fine);
    for file in &all {
        let mut src = String::new();
        if file == "-" {
            if let Err(e) = std::io::stdin().read_to_string(&mut src) {
                eprintln!("error: cannot read the input: {e}");
                return ExitCode::from(2);
            }
        } else {
            match read(file) {
                Some(text) => src = text,
                None => {
                    failed = true;
                    continue;
                }
            }
        }
        match quartile::format(file, &src) {
            Ok(new) if file == "-" && !only_check => quartile::host::print(&new),
            Ok(new) if new == src => {}
            Ok(_) if only_check => {
                say!("{file} is not formatted");
                changed = true;
            }
            Ok(new) => match std::fs::write(file, new) {
                Ok(()) => say!("formatted {file}"),
                Err(e) => {
                    eprintln!("error: cannot write {file}: {e}");
                    failed = true;
                }
            },
            Err(e) => {
                eprint!("{e}");
                failed = true;
            }
        }
    }
    ExitCode::from(if failed { 2 } else { changed as u8 })
}

/// Writes what was made from a script, to `out` or a file with its name.
fn write(script: &str, ending: &str, out: Option<&Path>, content: &str) -> ExitCode {
    let made = Path::new(script).with_extension(ending);
    let out = out.unwrap_or(Path::new(made.file_name().unwrap_or_default()));
    match std::fs::write(out, content) {
        Ok(()) => {
            say!("made {}", out.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: cannot write {}: {e}", out.display());
            ExitCode::FAILURE
        }
    }
}

/// Where the files of a script are.
fn folder_of<'a>(file: &'a str, folder: Option<&'a str>) -> &'a Path {
    folder.map(Path::new).or(Path::new(file).parent()).unwrap_or(Path::new(""))
}

fn script(file: &str, folder: Option<&str>, options: Options) -> ExitCode {
    let Some(src) = read(file) else { return ExitCode::from(2) };
    let ok = quartile::run(file, &src, folder_of(file, folder), options);
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn list() {
    say!("Steps, for pipelines:\n");
    for (_, form, about) in quartile::steps() {
        say!("  {form}\n      {about}");
    }
    say!("\nFunctions, for `where`, `derive` and ordinary code:\n");
    for f in functions::all() {
        let (params, ret) = f.code.signature();
        let params: Vec<String> = params.iter().map(|p| p.to_string()).collect();
        say!(
            "  {}({}) -> {ret}\n      {} `{}` gives {}",
            f.name,
            params.join(", "),
            f.about,
            f.example,
            f.gives
        );
    }
    say!("\nAggregates, for `group`, `summarize` and `compute`:\n");
    for a in aggregates::all() {
        let inputs: Vec<String> = a.kinds.iter().map(|k| k.input.to_string()).collect();
        let mut takes = if a.name == "count" { String::new() } else { inputs.join(" or ") };
        if a.name == aggregates::WITH_SHARE {
            takes += ", 0.25";
        }
        let example: Vec<String> = a.example.iter().map(|v| v.to_string()).collect();
        say!(
            "  {}({takes})\n      {} For {} it gives {}",
            a.name,
            a.about,
            example.join(", "),
            a.gives
        );
    }
    say!("\nWindow functions, for `window`, which can also use the aggregates:\n");
    for w in window::WINDOWS {
        say!("  {}\n      {}", w.form, w.about);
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
            say!("Made {name}. Try:\n  cd {name}\n  quartile run main.qtl");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: cannot make {name}: {e}");
            ExitCode::FAILURE
        }
    }
}
