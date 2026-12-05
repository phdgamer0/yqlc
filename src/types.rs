use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Base {
    I32,
    I64,
    F64,
    Decimal,
    Bool,
    /// `String<N>` when `Some(N)`, unbounded `String` otherwise.
    Str(Option<u64>),
    Date,
    Time,
    DateTime,
    /// A moment in time (`timestamptz`); PostgreSQL only.
    DateTimeTz,
    Bytes,
    Uuid,
    Json,
    /// Text that is one of a fixed set of values (sorted, without duplicates): `type Status =
    /// enum("open", "closed");`, or a text column whose CHECK constraint lists its values.
    Enum(Vec<String>),
    /// A DB column whose declared type has no YQL equivalent; using it is an error (E0502).
    Unmappable(String),
    /// Poisoned type after an earlier error; suppresses follow-on diagnostics.
    #[default]
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ty {
    pub base: Base,
    pub nullable: bool,
}

impl Ty {
    pub fn new(base: Base) -> Self {
        Self { base, nullable: false }
    }
    pub fn nullable(base: Base) -> Self {
        Self { base, nullable: true }
    }
    pub fn error() -> Self {
        Self::new(Base::Error)
    }
    pub fn bool() -> Self {
        Self::new(Base::Bool)
    }
    pub fn is_error(&self) -> bool {
        self.base == Base::Error
    }
    pub fn with_nullable(&self, nullable: bool) -> Self {
        Self { base: self.base.clone(), nullable }
    }
}

impl Base {
    pub fn is_numeric(&self) -> bool {
        matches!(self, Base::I32 | Base::I64 | Base::F64 | Base::Decimal)
    }
    pub fn is_integer(&self) -> bool {
        matches!(self, Base::I32 | Base::I64)
    }
    pub fn is_orderable(&self) -> bool {
        matches!(self, Base::I32 | Base::I64 | Base::F64 | Base::Decimal | Base::Str(_) | Base::Enum(_) | Base::Date | Base::Time | Base::DateTime | Base::DateTimeTz)
    }
    /// Text: a string or an enum (whose values are strings).
    pub fn is_str(&self) -> bool {
        matches!(self, Base::Str(_) | Base::Enum(_))
    }

    /// The string type of a text value: an enum's values are strings as long as its longest member.
    pub fn as_str(&self) -> Base {
        match self {
            Base::Enum(m) => Base::Str(Some(m.iter().map(|s| s.chars().count() as u64).max().unwrap_or(0))),
            b => b.clone(),
        }
    }

    /// The members of an enum.
    pub fn members(&self) -> Option<&[String]> {
        match self {
            Base::Enum(m) => Some(m),
            _ => None,
        }
    }

    /// An enum of these values (sorted, without duplicates).
    pub fn enum_of(mut members: Vec<String>) -> Base {
        members.sort();
        members.dedup();
        Base::Enum(members)
    }

    /// Same type for operators: everything must match exactly, except that string lengths are
    /// irrelevant (`String<10> == String<200>` is fine), and enums are text.
    pub fn same_kind(&self, other: &Base) -> bool {
        match (self, other) {
            (a, b) if a.is_str() && b.is_str() => true,
            (a, b) => a == b,
        }
    }
}

impl fmt::Display for Base {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Base::I32 => write!(f, "i32"),
            Base::I64 => write!(f, "i64"),
            Base::F64 => write!(f, "f64"),
            Base::Decimal => write!(f, "Decimal"),
            Base::Bool => write!(f, "bool"),
            Base::Str(Some(n)) => write!(f, "String<{n}>"),
            Base::Str(None) => write!(f, "String"),
            Base::Date => write!(f, "Date"),
            Base::Time => write!(f, "Time"),
            Base::DateTime => write!(f, "DateTime"),
            Base::DateTimeTz => write!(f, "DateTimeTz"),
            Base::Bytes => write!(f, "Bytes"),
            Base::Uuid => write!(f, "Uuid"),
            Base::Json => write!(f, "Json"),
            Base::Enum(m) => write!(f, "enum({})", m.iter().map(|s| serde_json::Value::String(s.clone()).to_string()).collect::<Vec<_>>().join(", ")),
            Base::Unmappable(d) => write!(f, "<unmappable `{d}`>"),
            Base::Error => write!(f, "{{error}}"),
        }
    }
}

impl Ty {
    /// Reads a type written by `Display` (`String<200>?`, `i64` …), as `let view` records them.
    pub fn parse(s: &str) -> Option<Ty> {
        let (s, nullable) = match s.strip_suffix('?') {
            Some(b) => (b, true),
            None => (s, false),
        };
        let base = match s {
            "i32" => Base::I32,
            "i64" => Base::I64,
            "f64" => Base::F64,
            "Decimal" => Base::Decimal,
            "bool" => Base::Bool,
            "String" => Base::Str(None),
            "Date" => Base::Date,
            "Time" => Base::Time,
            "DateTime" => Base::DateTime,
            "DateTimeTz" => Base::DateTimeTz,
            "Bytes" => Base::Bytes,
            "Uuid" => Base::Uuid,
            "Json" => Base::Json,
            _ if s.starts_with("enum(") => {
                let v: serde_json::Value = serde_json::from_str(&format!("[{}]", s.strip_prefix("enum(")?.strip_suffix(')')?)).ok()?;
                let members: Option<Vec<String>> = v.as_array()?.iter().map(|m| m.as_str().map(str::to_string)).collect();
                Base::enum_of(members?)
            }
            _ => Base::Str(Some(s.strip_prefix("String<")?.strip_suffix('>')?.parse().ok()?)),
        };
        Some(Ty { base, nullable })
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.base, if self.nullable { "?" } else { "" })
    }
}

/// Maps a declared SQL column type to a YQL type (docs/SPEC.md §7 "Introspected type mapping").
/// SQLite stores every integer as 64-bit, so all integer types map to `i64` there.
pub fn map_sqlite_type(decl: &str) -> Base {
    let up = decl.trim().to_ascii_uppercase();
    let (head, arg) = match up.find('(') {
        Some(i) => (up[..i].trim().to_string(), up[i + 1..].trim_end_matches(')').trim().to_string()),
        None => (up.clone(), String::new()),
    };
    let len = arg.split(',').next().and_then(|a| a.trim().parse::<u64>().ok());
    match head.as_str() {
        "INTEGER" | "INT" | "BIGINT" | "SMALLINT" | "TINYINT" | "MEDIUMINT" | "INT2" | "INT4" | "INT8" | "UNSIGNED BIG INT" => Base::I64,
        "REAL" | "DOUBLE" | "DOUBLE PRECISION" | "FLOAT" => Base::F64,
        "NUMERIC" | "DECIMAL" => Base::Decimal,
        "VARCHAR" | "NVARCHAR" | "CHAR" | "NCHAR" | "CHARACTER" | "VARYING CHARACTER" | "NATIVE CHARACTER" => match len {
            Some(n) => Base::Str(Some(n)),
            None => Base::Str(None),
        },
        "TEXT" | "CLOB" => Base::Str(None),
        "DATE" => Base::Date,
        "TIME" => Base::Time,
        "DATETIME" | "TIMESTAMP" => Base::DateTime,
        "BLOB" => Base::Bytes,
        "BOOLEAN" | "BOOL" => Base::Bool,
        "UUID" => Base::Uuid,
        // `JSON TEXT` is what `create table` declares: text affinity, so `'123'` stays text
        "JSON" | "JSON TEXT" => Base::Json,
        _ => Base::Unmappable(decl.trim().to_string()),
    }
}

/// The declared SQLite type of a column; introspection maps it back to the same YQL type.
/// `rowid` is `@pk @auto` (`INTEGER PRIMARY KEY`); any other single-column `i64` key is declared
/// `BIGINT`, because SQLite would make an `INTEGER PRIMARY KEY` fill itself in.
pub fn sqlite_decl(base: &Base, rowid: bool, pk: bool) -> Option<String> {
    Some(match base {
        Base::I64 if rowid => "INTEGER".to_string(),
        Base::I64 if pk => "BIGINT".to_string(),
        Base::I64 => "INTEGER".to_string(),
        Base::F64 => "REAL".to_string(),
        Base::Decimal => "NUMERIC".to_string(),
        Base::Bool => "BOOLEAN".to_string(),
        Base::Str(Some(n)) => format!("VARCHAR({n})"),
        Base::Str(None) | Base::Enum(_) => "TEXT".to_string(),
        Base::Date => "DATE".to_string(),
        Base::Time => "TIME".to_string(),
        Base::DateTime => "DATETIME".to_string(),
        Base::Bytes => "BLOB".to_string(),
        Base::Uuid => "UUID".to_string(),
        Base::Json => "JSON TEXT".to_string(),
        Base::I32 | Base::DateTimeTz | Base::Unmappable(_) | Base::Error => return None,
    })
}

/// The declared type of a column in a STRICT table, which allows only `INT`, `INTEGER`, `REAL`,
/// `TEXT`, `BLOB` and `ANY`. `INT PRIMARY KEY` is a key that is not the rowid alias.
pub fn sqlite_strict_decl(base: &Base, rowid: bool, pk: bool) -> Option<&'static str> {
    Some(match base {
        Base::I64 | Base::Bool if pk && !rowid => "INT",
        Base::I64 | Base::Bool => "INTEGER",
        Base::F64 => "REAL",
        // stored as given: a number stays the integer or real it was written as (NUMERIC would
        // store `2.0` as the integer 2; the value is the same)
        Base::Decimal => "ANY",
        Base::Str(_) | Base::Enum(_) | Base::Date | Base::Time | Base::DateTime | Base::Uuid | Base::Json => "TEXT",
        Base::Bytes => "BLOB",
        Base::I32 | Base::DateTimeTz | Base::Unmappable(_) | Base::Error => return None,
    })
}

/// Whether a STRICT column needs its YQL type written next to it (`/* yqlc: Date */`), because
/// the declared type alone would read back as another type. An enum is read from its CHECK.
pub fn strict_needs_type_comment(base: &Base) -> bool {
    matches!(base, Base::Decimal | Base::Bool | Base::Str(Some(_)) | Base::Date | Base::Time | Base::DateTime | Base::Uuid | Base::Json)
}

/// The SQL dialect of a `#Db = dialect("...")` directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
}

impl Dialect {
    pub fn parse(s: &str) -> Option<Dialect> {
        match s {
            "sqlite" => Some(Dialect::Sqlite),
            "postgres" => Some(Dialect::Postgres),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Dialect::Sqlite => "sqlite",
            Dialect::Postgres => "postgres",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_mapping() {
        assert_eq!(map_sqlite_type("INTEGER"), Base::I64);
        assert_eq!(map_sqlite_type("NVARCHAR(200)"), Base::Str(Some(200)));
        assert_eq!(map_sqlite_type("varchar ( 20 )"), Base::Str(Some(20)));
        assert_eq!(map_sqlite_type("NUMERIC(10,2)"), Base::Decimal);
        assert_eq!(map_sqlite_type("DATETIME"), Base::DateTime);
        assert_eq!(map_sqlite_type("TEXT"), Base::Str(None));
        assert_eq!(map_sqlite_type(""), Base::Unmappable(String::new()));
        assert_eq!(map_sqlite_type("GEOMETRY"), Base::Unmappable("GEOMETRY".into()));
    }

    #[test]
    fn declared_types_read_back_as_the_same_type() {
        let bases = [Base::I64, Base::F64, Base::Decimal, Base::Bool, Base::Str(Some(120)), Base::Str(None), Base::Date, Base::Time, Base::DateTime, Base::Bytes, Base::Uuid, Base::Json];
        for b in bases {
            for (rowid, pk) in [(false, false), (true, true), (false, true)] {
                if rowid && b != Base::I64 {
                    continue;
                }
                let decl = sqlite_decl(&b, rowid, pk).unwrap();
                assert_eq!(map_sqlite_type(&decl), b, "{decl}");
            }
        }
        assert_eq!(sqlite_decl(&Base::I32, false, false), None);
    }

    #[test]
    fn display() {
        assert_eq!(Ty::nullable(Base::Str(Some(5))).to_string(), "String<5>?");
        assert_eq!(Ty::new(Base::I64).to_string(), "i64");
        let e = Ty::nullable(Base::enum_of(vec!["b".into(), "a \"q\"".into(), "b".into()]));
        assert_eq!(e.to_string(), "enum(\"a \\\"q\\\"\", \"b\")?");
        assert_eq!(Ty::parse(&e.to_string()), Some(e));
    }
}
