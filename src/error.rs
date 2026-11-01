use std::error::Error;
use std::fmt;

#[repr(u8)]
#[derive(Debug)]
pub enum Err {
    InvalidToken(usize, usize, String),
    Parse(usize, usize, String),
    Flag(String, &'static str),
}

impl fmt::Display for Err {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Err::InvalidToken(line, char, msg) => write!(f, "[{}:{}] Invalid Token: '{}'", line, char, msg),
            Err::Parse(line, char, msg) => write!(f, "[{}:{}] Could not parse: '{}'", line, char, msg),
            Err::Flag(msg, usg) => write!(f, "Invalid uasge of flag/s. {}\n{}", msg, usg),
        }
    }
}

impl Error for Err {}
