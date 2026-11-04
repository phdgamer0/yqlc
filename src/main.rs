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
        Command::Explain(code) => {
            let code = code.to_ascii_uppercase();
            return match yqlc::explain::explain(&code) {
                Some(text) => {
                    println!("{code}\n\n{text}");
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("error: `{code}` is not a yqlc error code");
                    ExitCode::from(2)
                }
            };
        }
        Command::Compile(a) => a,
    };

    let file_name = args.in_path.display().to_string();
    let src = match std::fs::read(&args.in_path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => {
                eprintln!("error: `{file_name}` is not valid UTF-8");
                return ExitCode::from(2);
            }
        },
        Err(e) => {
            eprintln!("error: cannot read `{file_name}`: {e}");
            return ExitCode::from(2);
        }
    };
    let base_dir = args.in_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let loader = FsLoader { base_dir: base_dir.clone() };
    let opts = Options { pedantic: args.pedantic, opt_level: args.opt_level };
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
            return ExitCode::FAILURE;
        }
        if let Err(e) = std::fs::write(&path, content) {
            eprintln!("error: cannot write `{}`: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
