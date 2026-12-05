use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Human,
    Json,
}

#[derive(Debug, PartialEq)]
pub struct CompileArgs {
    pub in_path: PathBuf,
    pub out_path: Option<PathBuf>,
    pub target: Option<String>,
    pub allow_warnings: bool,
    pub pedantic: bool,
    pub strict: bool,
    pub opt_level: u8,
    pub format: Format,
    pub impact: bool,
    pub explain_opt: bool,
}

#[derive(Debug, PartialEq)]
pub struct FixArgs {
    pub in_path: PathBuf,
    pub dry_run: bool,
    pub pedantic: bool,
    pub strict: bool,
}

#[derive(Debug, PartialEq)]
pub struct ConnectArgs {
    pub dialect: String,
    pub db_path: PathBuf,
    pub out_path: Option<PathBuf>,
    pub name: Option<String>,
    pub force: bool,
}

/// `yqlc fmt [--check] [--max-width N] [--indent N] [--lang yql|sql] PATH…`
#[derive(Debug, PartialEq)]
pub struct FmtArgs {
    /// Files and directories; `-` is standard input.
    pub paths: Vec<PathBuf>,
    pub check: bool,
    pub max_width: Option<usize>,
    pub indent: Option<usize>,
    /// The language of standard input (otherwise by file extension).
    pub lang: Option<crate::fmt::Lang>,
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Compile(CompileArgs),
    Fix(FixArgs),
    Fmt(FmtArgs),
    Connect(ConnectArgs),
    /// `yqlc schema pull URL|env:VAR [-o FILE.json]`
    SchemaPull { url: String, out_path: Option<PathBuf> },
    Lsp,
    Explain(String),
    Help,
    Version,
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn show_usage() -> &'static str {
    "YQLC - a type-safe, ahead-of-time compiler from YQL to SQL
Usage: yqlc -c FILE [FLAGS]
       yqlc fix FILE [--dry-run] [--pedantic] [--strict]
       yqlc fmt [--check] PATH...
       yqlc connect sqlite DB_FILE [-o FILE.yql] [--name NAME] [--force]
       yqlc schema pull URL|env:VAR [-o FILE.json]
       yqlc explain CODE|LINT
       yqlc lsp
    -c    --compile  FILE      The .yql file to compile
    -o    --output   PATH      Output file, or a directory (ending in `/`) for one file per database.
                               Without -o the SQL is printed to standard output
    -t    --target   DIALECT   Override the dialect of every database (sqlite)
          --allow-warnings     Warnings no longer fail the build (by default they do)
          --pedantic           Enable the pedantic lint group
          --strict             Pedantic lints on, and the lints about wrong results, slow queries
                               and unsafe writes are errors (`--allow-warnings` does not relax them)
          --impact             Count the rows each write affects on server databases too
                               (always on for sqlite unless the file says `#impact off;`)
    -O0 | -O1 | -O2            Optimizer level (default -O1)
          --explain-opt        Report every optimizer rewrite
          --format   human|json  Diagnostic format (default human)

    fix FILE                   Apply the machine-applicable suggestions to FILE, in place
          --dry-run            Print the changes instead of writing them

    fmt PATH...                Format .yql and .sql files in place (directories: every such
                               file in them). Settings come from the nearest `yqlfmt.toml`
          --check              Change nothing; list the files that are not formatted (exit 1)
          --max-width N        Line width (default 100)
          --indent    N        Spaces per indentation level (default 4)
          --lang      yql|sql  The language of `-` (standard input, printed formatted)

    connect sqlite DB_FILE     Write a starter .yql file for an existing database, with its
                               schema as a comment at the bottom (printed without -o)
          --name     NAME      The database handle name (default: from the file name)
          --force              Overwrite an existing output file

    lsp                        Run the language server on standard input/output
    -v    --version            Print the version
    -h    --help               Print this message"
}

fn value(it: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<String, String> {
    match it.next() {
        Some(v) => v.into_string().map_err(|_| format!("the value of `{flag}` is not valid UTF-8")),
        None => Err(format!("`{flag}` needs a value")),
    }
}

/// Parses the arguments after the program name.
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut it = args.into_iter();
    let mut in_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut target: Option<String> = None;
    let mut allow_warnings = false;
    let mut pedantic = false;
    let mut strict = false;
    let mut opt_level: Option<u8> = None;
    let mut format: Option<Format> = None;
    let mut impact = false;
    let mut explain_opt = false;
    let mut first = true;
    while let Some(raw) = it.next() {
        let arg = raw.into_string().map_err(|_| "arguments must be valid UTF-8".to_string())?;
        let first_arg = first;
        if first && arg == "explain" {
            let code = value(&mut it, "explain")?;
            if let Some(extra) = it.next() {
                return Err(format!("unexpected argument `{}`", extra.to_string_lossy()));
            }
            return Ok(Command::Explain(code));
        }
        if first && arg == "fix" {
            return parse_fix(it);
        }
        if first && arg == "fmt" {
            return parse_fmt(it);
        }
        if first && arg == "connect" {
            return parse_connect(it);
        }
        if first && arg == "schema" {
            return parse_schema(it);
        }
        if first && arg == "lsp" {
            // editor clients add their transport flags (vscode-languageclient: `--stdio`,
            // `--clientProcessId=N`); stdio is the only transport, so they need no action
            for extra in it {
                let e = extra.to_string_lossy();
                if e != "--stdio" && !e.starts_with("--clientProcessId") {
                    return Err(format!("unexpected argument `{e}`; `lsp` takes none"));
                }
            }
            return Ok(Command::Lsp);
        }
        first = false;
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-v" | "--version" => return Ok(Command::Version),
            "-c" | "--compile" => {
                if in_path.is_some() {
                    return Err("`--compile` is given more than once".to_string());
                }
                in_path = Some(PathBuf::from(value(&mut it, &arg)?));
            }
            "-o" | "--output" => {
                if out_path.is_some() {
                    return Err("`--output` is given more than once".to_string());
                }
                out_path = Some(PathBuf::from(value(&mut it, &arg)?));
            }
            "-t" | "--target" => {
                if target.is_some() {
                    return Err("`--target` is given more than once".to_string());
                }
                let t = value(&mut it, &arg)?.to_lowercase();
                match t.as_str() {
                    "sqlite" => target = Some(t),
                    "postgres" | "postgresql" | "mysql" | "tsql" => return Err(format!("target `{t}` is not supported yet; only `sqlite` is implemented")),
                    _ => return Err(format!("unknown target `{t}`; expected sqlite, postgres, mysql or tsql")),
                }
            }
            "--allow-warnings" => allow_warnings = true,
            "--pedantic" => pedantic = true,
            "--strict" => strict = true,
            "--impact" => impact = true,
            "--explain-opt" => explain_opt = true,
            "-O0" | "-O1" | "-O2" => {
                if opt_level.is_some() {
                    return Err("the optimizer level is given more than once".to_string());
                }
                opt_level = Some(arg.as_bytes()[2] - b'0');
            }
            "--format" => {
                if format.is_some() {
                    return Err("`--format` is given more than once".to_string());
                }
                format = Some(match value(&mut it, &arg)?.as_str() {
                    "human" => Format::Human,
                    "json" => Format::Json,
                    other => return Err(format!("unknown format `{other}`; expected `human` or `json`")),
                });
            }
            other => {
                return Err(if other.starts_with('-') {
                    format!("unknown flag `{other}`")
                }
                else if !first_arg && other == "fix" {
                    "`fix` is a subcommand and must come first: `yqlc fix FILE`".to_string()
                }
                else {
                    format!("unexpected argument `{other}`; did you mean `-c {other}`?")
                });
            }
        }
    }
    let Some(in_path) = in_path else {
        return Err("no input file; pass one with `-c FILE`".to_string());
    };
    Ok(Command::Compile(CompileArgs {
        in_path,
        out_path,
        target,
        allow_warnings,
        pedantic,
        strict,
        opt_level: opt_level.unwrap_or(1),
        format: format.unwrap_or(Format::Human),
        impact,
        explain_opt,
    }))
}

fn parse_schema(it: impl Iterator<Item = OsString>) -> Result<Command, String> {
    const USAGE: &str = "usage: yqlc schema pull URL|env:VAR [-o FILE.json]";
    let args: Vec<String> = it.map(|a| a.into_string().map_err(|_| "arguments must be valid UTF-8".to_string())).collect::<Result<_, _>>()?;
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["pull", url] if !url.starts_with('-') => Ok(Command::SchemaPull { url: url.to_string(), out_path: None }),
        ["pull", url, "-o" | "--output", out] | ["pull", "-o" | "--output", out, url] if !url.starts_with('-') => Ok(Command::SchemaPull { url: url.to_string(), out_path: Some(PathBuf::from(out)) }),
        _ => Err(USAGE.to_string()),
    }
}

fn parse_connect(mut it: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut positional: Vec<String> = Vec::new();
    let mut out_path = None;
    let mut name = None;
    let mut force = false;
    while let Some(raw) = it.next() {
        let arg = raw.into_string().map_err(|_| "arguments must be valid UTF-8".to_string())?;
        match arg.as_str() {
            "-o" | "--output" if out_path.is_none() => out_path = Some(PathBuf::from(value(&mut it, &arg)?)),
            "--name" if name.is_none() => {
                let n = value(&mut it, &arg)?;
                if !n.starts_with(|c: char| c.is_ascii_alphabetic()) || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return Err(format!("`{n}` is not a valid database name; use letters, digits and `_`, starting with a letter"));
                }
                name = Some(n);
            }
            "--force" => force = true,
            "-o" | "--output" | "--name" => return Err(format!("`{arg}` is given more than once")),
            other if other.starts_with('-') => return Err(format!("unknown flag `{other}` for `connect`")),
            _ => positional.push(arg),
        }
    }
    let [dialect, db] = <[String; 2]>::try_from(positional).map_err(|_| "usage: yqlc connect sqlite DB_FILE [-o FILE.yql]".to_string())?;
    let dialect = dialect.to_lowercase();
    match dialect.as_str() {
        "sqlite" => {}
        "postgres" | "postgresql" | "mysql" | "tsql" => return Err(format!("`{dialect}` is not supported yet; only `sqlite` is implemented")),
        _ => return Err(format!("unknown dialect `{dialect}`; expected sqlite, postgres, mysql or tsql")),
    }
    Ok(Command::Connect(ConnectArgs { dialect, db_path: PathBuf::from(db), out_path, name, force }))
}

fn parse_fix(it: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut in_path: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut pedantic = false;
    let mut strict = false;
    for raw in it {
        let arg = raw.into_string().map_err(|_| "arguments must be valid UTF-8".to_string())?;
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--pedantic" => pedantic = true,
            "--strict" => strict = true,
            other if other.starts_with('-') => return Err(format!("unknown flag `{other}` for `fix`")),
            other => {
                if in_path.is_some() {
                    return Err(format!("unexpected argument `{other}`; `fix` takes one file"));
                }
                in_path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(in_path) = in_path else {
        return Err("no input file; use `yqlc fix FILE`".to_string());
    };
    Ok(Command::Fix(FixArgs { in_path, dry_run, pedantic, strict }))
}

fn parse_fmt(mut it: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut a = FmtArgs { paths: Vec::new(), check: false, max_width: None, indent: None, lang: None };
    let number = |flag: &str, v: String, lo: usize, hi: usize| -> Result<usize, String> {
        v.parse::<usize>().ok().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!("`{flag}` takes a whole number from {lo} to {hi}, not `{v}`"))
    };
    while let Some(raw) = it.next() {
        let arg = raw.into_string().map_err(|_| "arguments must be valid UTF-8".to_string())?;
        match arg.as_str() {
            "--check" => a.check = true,
            "--max-width" => a.max_width = Some(number(&arg, value(&mut it, &arg)?, 20, 1000)?),
            "--indent" => a.indent = Some(number(&arg, value(&mut it, &arg)?, 1, 16)?),
            "--lang" => {
                a.lang = Some(match value(&mut it, &arg)?.as_str() {
                    "yql" => crate::fmt::Lang::Yql,
                    "sql" => crate::fmt::Lang::Sql,
                    other => return Err(format!("unknown language `{other}`; expected `yql` or `sql`")),
                })
            }
            "-" => a.paths.push(PathBuf::from("-")),
            other if other.starts_with('-') => return Err(format!("unknown flag `{other}` for `fmt`")),
            other => a.paths.push(PathBuf::from(other)),
        }
    }
    if a.paths.is_empty() {
        return Err("no files; use `yqlc fmt FILE…` (or `-` for standard input)".to_string());
    }
    if a.lang.is_some() && !a.paths.iter().any(|p| p.as_os_str() == "-") {
        return Err("`--lang` is for standard input (`-`); files are formatted by their extension".to_string());
    }
    Ok(Command::Fmt(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_args() {
        let Ok(Command::Fmt(a)) = p(&["fmt", "--check", "a.yql", "dir", "--max-width", "80"]) else { panic!() };
        assert_eq!(a.paths, [PathBuf::from("a.yql"), PathBuf::from("dir")]);
        assert!(a.check);
        assert_eq!(a.max_width, Some(80));
        assert!(p(&["fmt"]).is_err());
        assert!(p(&["fmt", "--indent", "0", "a.yql"]).is_err());
        assert!(p(&["fmt", "--lang", "sql", "a.sql"]).is_err());
        assert!(matches!(p(&["fmt", "--lang", "sql", "-"]), Ok(Command::Fmt(FmtArgs { lang: Some(crate::fmt::Lang::Sql), .. }))));
    }

    fn p(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn compile_flags() {
        let Ok(Command::Compile(c)) = p(&["-c", "a.yql", "-o", "out/", "-O2", "--allow-warnings", "--format", "json"]) else { panic!() };
        assert_eq!(c.in_path, PathBuf::from("a.yql"));
        assert_eq!(c.out_path, Some(PathBuf::from("out/")));
        assert_eq!(c.opt_level, 2);
        assert!(c.allow_warnings);
        assert_eq!(c.format, Format::Json);
        let Ok(Command::Compile(c)) = p(&["--compile", "a.yql"]) else { panic!() };
        assert_eq!(c.opt_level, 1);
        assert_eq!(c.format, Format::Human);
    }

    #[test]
    fn errors_instead_of_panics() {
        assert!(p(&[]).is_err());
        assert!(p(&["-c"]).is_err());
        assert!(p(&["-c", "a", "-c", "b"]).is_err());
        assert!(p(&["-c", "a", "--bogus"]).is_err());
        assert!(p(&["a.yql"]).unwrap_err().contains("-c a.yql"));
        assert!(p(&["-c", "a", "-t", "oracle"]).is_err());
        assert!(p(&["-c", "a", "-O1", "-O2"]).is_err());
        assert!(p(&["explain"]).is_err());
    }

    #[test]
    fn other_commands() {
        assert_eq!(p(&["explain", "E0304"]), Ok(Command::Explain("E0304".into())));
        assert_eq!(p(&["fix", "a.yql", "--dry-run"]), Ok(Command::Fix(FixArgs { in_path: PathBuf::from("a.yql"), dry_run: true, pedantic: false, strict: false })));
        assert!(p(&["fix"]).is_err());
        assert_eq!(
            p(&["connect", "sqlite", "x.db", "-o", "a.yql", "--name", "Shop"]),
            Ok(Command::Connect(ConnectArgs { dialect: "sqlite".into(), db_path: PathBuf::from("x.db"), out_path: Some(PathBuf::from("a.yql")), name: Some("Shop".into()), force: false }))
        );
        assert!(p(&["connect", "x.db"]).is_err());
        assert!(p(&["connect", "sqlite", "x.db", "--name", "1x"]).is_err());
        assert_eq!(p(&["schema", "pull", "env:DATABASE_URL", "-o", "hr.json"]), Ok(Command::SchemaPull { url: "env:DATABASE_URL".into(), out_path: Some(PathBuf::from("hr.json")) }));
        assert!(p(&["schema", "pull"]).is_err());
        assert!(p(&["schema", "push", "x"]).is_err());
        assert_eq!(p(&["lsp"]), Ok(Command::Lsp));
        assert_eq!(p(&["lsp", "--stdio", "--clientProcessId=42"]), Ok(Command::Lsp));
        assert!(p(&["lsp", "x"]).is_err());
        assert!(p(&["fix", "a", "b"]).is_err());
        assert!(p(&["-c", "a", "fix"]).unwrap_err().contains("must come first"));
        let Ok(Command::Compile(c)) = p(&["-c", "a", "--impact", "--explain-opt"]) else { panic!() };
        assert!(c.impact && c.explain_opt);
        assert_eq!(p(&["-h"]), Ok(Command::Help));
        assert_eq!(p(&["--version"]), Ok(Command::Version));
    }
}
