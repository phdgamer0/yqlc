use crate::error;
use std::env::ArgsOs;
use std::path::Path;

#[repr(u8)]
pub enum TargetLang {
    PostgreSQL,
    SQLite,
    MySQL,
    Tsql,
}

pub struct Res {
    pub in_path: Option<Box<Path>>,
    pub out_path: Option<Box<Path>>,
    pub target_lang: Option<TargetLang>,
}

impl Res {
    pub fn new(in_path: Option<Box<Path>>, out_path: Option<Box<Path>>, target_lang: Option<TargetLang>) -> Self {
        Self { in_path, out_path, target_lang }
    }
}

#[inline(always)]
pub fn show_usage() -> &'static str {
    "YQLC - A safe SQL Ahead of time compiler
Usage: yqlc <FLAGS>
    -c    --compile  FILE  # The target file to be compiled
    -o    --output   FILE  # The output file
    -t    --target   LANG  # The target language to be compiled into, currently supported languages are: PostgreSQL, SQLite, MySQL, TSQL
    -v    --version        # Prints the current version
    -h    --help           # Prints this message to standard output"
}

#[inline(always)]
pub fn get_target(s: &str) -> Option<TargetLang> {
    match s.to_lowercase().as_str() {
        "postgresql" => Some(TargetLang::PostgreSQL),
        "mysql" => Some(TargetLang::MySQL),
        "sqlite" => Some(TargetLang::SQLite),
        "tsql" => Some(TargetLang::Tsql),
        _ => None,
    }
}
#[inline(always)]
pub fn parse_os_args(args: ArgsOs) -> Result<Option<Res>, Box<dyn std::error::Error>> {
    let mut counter: usize = 1;
    let mut iter = args.into_iter();
    iter.next();
    let mut res: Res = Res::new(None, None, None);
    while let Some(s) = iter.next() {
        counter += 1;
        let c = s.into_string().unwrap();
        if c.starts_with("--") {
            if c.eq_ignore_ascii_case("--help") {
                println!("{}", show_usage());
                return Ok(None);
            }
            else if c.eq_ignore_ascii_case("--version") {
                println!("YQLC - version 0.1.0");
                return Ok(None);
            }
            else if c.eq_ignore_ascii_case("--output") {
                if res.out_path.is_none() {
                    res.out_path = Some(Box::from(Path::new(&(iter.next().unwrap().into_string().unwrap()))));
                    counter += 1;
                }
                else {
                    return Err(Box::new(error::Err::Flag(String::from("Duplicated output flag detected"), show_usage())));
                }
            }
            else if c.eq_ignore_ascii_case("--compile") {
                if res.in_path.is_none() {
                    res.in_path = Some(Box::from(Path::new(&(iter.next().unwrap().into_string().unwrap()))));
                    counter += 1;
                }
                else {
                    return Err(Box::new(error::Err::Flag(String::from("Duplicated compile flag detected"), show_usage())));
                }
            }
            else if c.eq_ignore_ascii_case("--target") {
                if res.target_lang.is_none() {
                    res.target_lang = get_target(iter.next().unwrap().into_string().unwrap().as_str());
                    if res.target_lang.is_none() {
                        return Err(Box::new(error::Err::Flag(String::from("Invalid target."), show_usage())));
                    }
                    counter += 1;
                }
                else {
                    return Err(Box::new(error::Err::Flag(String::from("Duplicated target flag detected"), show_usage())));
                }
            }
        }
    }
    if counter == 1 {
        return Err(Box::new(error::Err::Flag(String::from("No argument passed"), show_usage())));
    }
    if res.in_path.is_none() {
        return Err(Box::new(error::Err::Flag(String::from("No file given to compile"), show_usage())));
    }
    if res.out_path.is_none() {
        println!("Warning: no output file passed, using the default \"out.query\"...");
        res.out_path = Some(Box::from(Path::new("./out.query")));
    }
    if res.target_lang.is_none() {
        println!("Warning: no target language passed, using PostgreSQL as default...");
        res.target_lang = Some(TargetLang::PostgreSQL);
    }
    Ok(Some(res))
}
