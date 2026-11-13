//! `yqlc fmt`: formats YQL and SQL files (docs/SPEC.md §30).
//!
//! Both formatters change only the layout (and, in SQL, the letter case of keywords): after
//! formatting, the text is read again and must have the same tokens and comments, or nothing is
//! written.
pub mod doc;
pub mod sql;
pub mod yql;

use std::path::{Path, PathBuf};

/// How keywords are written in SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordCase {
    Upper,
    Lower,
    Preserve,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub max_width: usize,
    pub indent_width: usize,
    pub sql_keyword_case: KeywordCase,
}

impl Default for Config {
    fn default() -> Self {
        Config { max_width: 100, indent_width: 4, sql_keyword_case: KeywordCase::Upper }
    }
}

pub const CONFIG_FILE: &str = "yqlfmt.toml";

impl Config {
    /// Reads a `yqlfmt.toml`: `key = value` lines and `#` comments.
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut c = Config::default();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let at = |msg: String| format!("line {}: {msg}", n + 1);
            let (k, v) = line.split_once('=').ok_or_else(|| at(format!("expected `key = value`, found `{line}`")))?;
            let (k, v) = (k.trim(), v.trim());
            let int = |v: &str, lo: usize, hi: usize| -> Result<usize, String> {
                v.parse::<usize>().ok().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| at(format!("`{k}` must be a whole number from {lo} to {hi}, found `{v}`")))
            };
            match k {
                "max_width" => c.max_width = int(v, 20, 1000)?,
                "indent_width" => c.indent_width = int(v, 1, 16)?,
                "sql_keyword_case" => {
                    c.sql_keyword_case = match v.trim_matches('"') {
                        "upper" => KeywordCase::Upper,
                        "lower" => KeywordCase::Lower,
                        "preserve" => KeywordCase::Preserve,
                        other => return Err(at(format!("`sql_keyword_case` is \"upper\", \"lower\" or \"preserve\", found `{other}`"))),
                    }
                }
                other => return Err(at(format!("unknown setting `{other}`; the settings are `max_width`, `indent_width` and `sql_keyword_case`"))),
            }
        }
        Ok(c)
    }

    /// The `yqlfmt.toml` that applies to `file`: in its directory or the nearest one above.
    pub fn find(file: &Path) -> Option<PathBuf> {
        let start = std::fs::canonicalize(file).ok()?;
        let mut dir = start.parent();
        while let Some(d) = dir {
            let p = d.join(CONFIG_FILE);
            if p.is_file() {
                return Some(p);
            }
            dir = d.parent();
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Yql,
    Sql,
}

impl Lang {
    /// By file extension.
    pub fn of(path: &Path) -> Option<Lang> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "yql" => Some(Lang::Yql),
            "sql" => Some(Lang::Sql),
            _ => None,
        }
    }
}

/// Formats `src`. The result has the same tokens and comments as the source, or this is an error
/// (and nothing should be written).
pub fn format(src: &str, lang: Lang, cfg: &Config) -> Result<String, String> {
    let out = match lang {
        Lang::Yql => yql::format(src, cfg)?,
        Lang::Sql => sql::format(src, cfg)?,
    };
    let same = match lang {
        Lang::Yql => yql::same_tokens(src, &out),
        Lang::Sql => sql::same_tokens(src, &out),
    };
    if !same {
        return Err("internal error: formatting would change the code, so it was not formatted (please report this file)".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file() {
        let c = Config::parse("# mine\nmax_width = 80\nindent_width=2\nsql_keyword_case = \"lower\"\n").unwrap();
        assert_eq!(c, Config { max_width: 80, indent_width: 2, sql_keyword_case: KeywordCase::Lower });
        assert!(Config::parse("width = 80").unwrap_err().contains("unknown setting `width`"));
        assert!(Config::parse("max_width = 5").unwrap_err().contains("from 20 to 1000"));
        assert!(Config::parse("max_width").unwrap_err().contains("line 1"));
    }
}
