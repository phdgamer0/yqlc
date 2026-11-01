use std::env::args_os;
mod cli;
mod error;
mod tokenizer;
use cli::parse_os_args;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let val = parse_os_args(args_os())
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        })
        .unwrap();
    let mut _t = tokenizer::tokenize(&val.in_path.unwrap())?;

    Ok(())
}
