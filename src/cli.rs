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
    pub opt_level: u8,
    pub format: Format,
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Compile(CompileArgs),
    Explain(String),
    Help,
    Version,
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn show_usage() -> &'static str {
    "YQLC - a type-safe, ahead-of-time compiler from YQL to SQL
Usage: yqlc -c FILE [FLAGS]
       yqlc explain CODE
    -c    --compile  FILE      The .yql file to compile
    -o    --output   PATH      Output file, or a directory (ending in `/`) for one file per database.
                               Without -o the SQL is printed to standard output
    -t    --target   DIALECT   Override the dialect of every database (sqlite)
          --allow-warnings     Warnings no longer fail the build (by default they do)
          --pedantic           Enable the pedantic lint group
    -O0 | -O1 | -O2            Optimizer level (default -O1)
          --format   human|json  Diagnostic format (default human)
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
    let mut opt_level: Option<u8> = None;
    let mut format: Option<Format> = None;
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
                else if first_arg && other == "fix" {
                    "the `fix` subcommand is not implemented yet".to_string()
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
        opt_level: opt_level.unwrap_or(1),
        format: format.unwrap_or(Format::Human),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(p(&["-h"]), Ok(Command::Help));
        assert_eq!(p(&["--version"]), Ok(Command::Version));
    }
}
