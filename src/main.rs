use std::io::IsTerminal;
use std::process::ExitCode;
use yqlc::cli::{self, Command, Format};
use yqlc::{FsLoader, Options};

fn main() -> ExitCode {
    // The checker, optimizer and emitter are recursive. Expression depth is bounded by the parser,
    // and a generous stack keeps every legal program well within it.
    match std::thread::Builder::new().stack_size(256 * 1024 * 1024).spawn(run) {
        Ok(handle) => handle.join().unwrap_or(ExitCode::from(101)),
        Err(e) => {
            eprintln!("error: cannot start the compiler thread: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> ExitCode {
    let cmd = match cli::parse_args(std::env::args_os().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\n\n{}", cli::show_usage());
            return ExitCode::from(2);
        }
    };
    let args = match cmd {
        Command::Help => {
            println!("{}", cli::show_usage());
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("yqlc {}", cli::VERSION);
            return ExitCode::SUCCESS;
        }
        Command::Explain(code) => return explain(&code),
        Command::Fix(f) => return fix(&f),
        Command::Connect(c) => return connect(&c),
        Command::Lsp => return lsp(),
        Command::Compile(a) => a,
    };

    let file_name = args.in_path.display().to_string();
    let src = match read_source(&args.in_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let base_dir = args.in_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let loader = FsLoader { base_dir: base_dir.clone() };
    let opts = Options { pedantic: args.pedantic, opt_level: args.opt_level, impact: args.impact.then_some(true), explain_opt: args.explain_opt };
    let compiled = yqlc::compile(&src, &file_name, &loader, &opts);

    match args.format {
        Format::Human => {
            let color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
            eprint!("{}", yqlc::render_human(&compiled, &file_name, &src, color, args.allow_warnings));
        }
        Format::Json => eprint!("{}", yqlc::render_json(&compiled, &file_name, &src)),
    }
    if !compiled.success(args.allow_warnings) {
        return ExitCode::FAILURE;
    }

    let targets = match yqlc::output_paths(args.out_path.as_deref(), &compiled.outputs) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    // every SQL file gets its JSON manifest next to it
    let mut writes: Vec<(std::path::PathBuf, &str)> = Vec::new();
    for (path, i) in &targets {
        let manifest = yqlc::manifest_path(path);
        if manifest == *path {
            eprintln!("error: the output `{}` ends in `.json`, which is reserved for the manifest", path.display());
            return ExitCode::from(2);
        }
        writes.push((path.clone(), &compiled.outputs[*i].sql));
        writes.push((manifest, &compiled.outputs[*i].manifest));
    }
    let paths: Vec<std::path::PathBuf> = writes.iter().map(|(p, _)| p.clone()).collect();
    if let Err(e) = yqlc::check_output_targets(&paths, &args.in_path, &base_dir, &compiled.outputs) {
        eprintln!("error: {e}");
        return ExitCode::from(2);
    }
    if args.out_path.is_none() {
        for o in &compiled.outputs {
            print!("{}", o.sql);
        }
        return ExitCode::SUCCESS;
    }
    for (path, content) in writes {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            eprintln!("error: cannot create `{}`: {e}", dir.display());
            return ExitCode::from(2);
        }
        if let Err(e) = std::fs::write(&path, content) {
            eprintln!("error: cannot write `{}`: {e}", path.display());
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

fn read_source(path: &std::path::Path) -> Result<String, String> {
    let name = path.display();
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read `{name}`: {e}"))?;
    String::from_utf8(bytes).map_err(|_| format!("`{name}` is not valid UTF-8"))
}

/// `yqlc explain E0304` or `yqlc explain cross_join`.
fn explain(code: &str) -> ExitCode {
    let upper = code.to_ascii_uppercase();
    if let Some(text) = yqlc::explain::explain(&upper) {
        println!("{upper}\n\n{text}");
        return ExitCode::SUCCESS;
    }
    if let Some(text) = yqlc::explain::explain_lint(code) {
        println!("{code}\n\n{text}");
        return ExitCode::SUCCESS;
    }
    let names = yqlc::diag::ALL_LINTS.iter().map(|l| l.name());
    match yqlc::diag::did_you_mean(code, names) {
        Some(s) => eprintln!("error: `{code}` is not a yqlc error code or lint; did you mean `{s}`?"),
        None => eprintln!("error: `{code}` is not a yqlc error code or lint"),
    }
    ExitCode::from(2)
}

/// `yqlc fix FILE`: applies machine-applicable suggestions, re-checking after each round, until
/// none are left. The diagnostics that remain are printed as usual.
fn fix(args: &cli::FixArgs) -> ExitCode {
    const MAX_ROUNDS: usize = 10;
    let file_name = args.in_path.display().to_string();
    let original = match read_source(&args.in_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let base_dir = args.in_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let loader = FsLoader { base_dir };
    let opts = Options { pedantic: args.pedantic, ..Options::default() };
    let mut src = original.clone();
    let mut changes = Vec::new();
    let mut compiled = yqlc::compile(&src, &file_name, &loader, &opts);
    for _ in 0..MAX_ROUNDS {
        // only the main file is rewritten
        let (next, applied) = yqlc::fix::apply(&src, &compiled.modules.in_main_file(&compiled.diags, src.len()));
        if applied.is_empty() {
            break;
        }
        for a in &applied {
            let line = src[..a.span.start].matches('\n').count() + 1;
            changes.push(format!("{file_name}:{line}: {}", a.msg));
        }
        src = next;
        compiled = yqlc::compile(&src, &file_name, &loader, &opts);
    }
    let color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    if !compiled.diags.is_empty() {
        eprint!("{}", yqlc::render_human(&compiled, &file_name, &src, color, false));
    }
    if changes.is_empty() {
        eprintln!("no machine-applicable fixes for `{file_name}`");
        return if compiled.success(false) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    if args.dry_run {
        print!("{}", yqlc::fix::diff(&original, &src));
    }
    else if let Err(e) = std::fs::write(&args.in_path, &src) {
        eprintln!("error: cannot write `{file_name}`: {e}");
        return ExitCode::from(2);
    }
    let verb = if args.dry_run { "would apply" } else { "applied" };
    eprintln!("{verb} {} fix{}:", changes.len(), if changes.len() == 1 { "" } else { "es" });
    for c in &changes {
        eprintln!("  {c}");
    }
    if compiled.success(false) { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// `yqlc connect sqlite app.db -o app.yql`
fn connect(args: &cli::ConnectArgs) -> ExitCode {
    let shown = args.db_path.display();
    // never create a database: a typo in the path must not leave an empty file behind
    if !args.db_path.is_file() {
        eprintln!("error: `{shown}` is not a file");
        return ExitCode::from(2);
    }
    let schema = match yqlc::schema::introspect_sqlite(&args.db_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read the schema of `{shown}`: {e}");
            return ExitCode::from(2);
        }
    };
    let name = args.name.clone().unwrap_or_else(|| yqlc::connect::db_name(&args.db_path));
    let Some(out) = &args.out_path else {
        print!("{}", yqlc::connect::starter_file(&name, &args.dialect, &args.db_path.display().to_string(), &schema));
        return ExitCode::SUCCESS;
    };
    if out.exists() && !args.force {
        eprintln!("error: `{}` already exists; pass `--force` to overwrite it", out.display());
        return ExitCode::from(2);
    }
    // the directive's path is relative to the .yql file
    let abs = |p: &std::path::Path| std::path::absolute(p).map_err(|e| format!("cannot resolve `{}`: {e}", p.display()));
    let conn = match (abs(&args.db_path), abs(out)) {
        (Ok(db), Ok(o)) => yqlc::connect::relative(&db, o.parent().unwrap_or(std::path::Path::new("/"))),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let text = yqlc::connect::starter_file(&name, &args.dialect, &conn.display().to_string(), &schema);
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty())
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("error: cannot create `{}`: {e}", dir.display());
        return ExitCode::from(2);
    }
    if let Err(e) = std::fs::write(out, text) {
        eprintln!("error: cannot write `{}`: {e}", out.display());
        return ExitCode::from(2);
    }
    eprintln!("wrote `{}` ({} tables of `{name}`)", out.display(), schema.tables.len());
    ExitCode::SUCCESS
}

fn lsp() -> ExitCode {
    yqlc::lsp::run();
    ExitCode::SUCCESS
}
