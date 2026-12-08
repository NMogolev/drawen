use std::fmt;

/// The storage class of a [`Value`] or the affinity of a declared column type.
///
/// The variant set mirrors the value classes of a SQL database rather than
/// Rust's primitive types, so a record can describe a column before it holds a
/// value. A driver may refine the affinity it reports; application code should
/// treat [`DataType::from_declared`] as a starting point, not a validation
/// rule.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DataType {
    /// The type is unknown, or the value is absent (`NULL`).
    #[default]
    Null,
    /// A 64-bit signed integer.
    Integer,
    /// A 64-bit IEEE-754 floating-point number.
    Real,
    /// UTF-8 text.
    Text,
    /// A byte string.
    Blob,
    /// A calendar date without a time of day.
    Date,
    /// A time of day without a date.
    Time,
    /// A calendar date with a time of day.
    DateTime,
    /// A boolean, stored by most drivers as an integer.
    Bool,
}

impl DataType {
    /// Maps a declared SQL column type such as `VARCHAR(64)` to an affinity.
    ///
    /// Parenthesized modifiers are ignored. Integer spellings map to
    /// [`DataType::Integer`], floating-point and decimal spellings to
    /// [`DataType::Real`], a boolean spelling to [`DataType::Bool`], date and
    /// time spellings to their variants, binary spellings to
    /// [`DataType::Blob`], and any other non-empty spelling to
    /// [`DataType::Text`]. An empty declaration is [`DataType::Null`].
    #[must_use]
    pub fn from_declared(declared: &str) -> Self {
        let name = declared
            .split_once('(')
            .map_or(declared, |(name, _)| name)
            .trim()
            .to_ascii_uppercase();
        match name.as_str() {
            "" => Self::Null,
            "BOOL" | "BOOLEAN" => Self::Bool,
            "DATE" => Self::Date,
            "TIME" | "TIME WITH TIME ZONE" => Self::Time,
            "DATETIME" | "TIMESTAMP" | "TIMESTAMP WITH TIME ZONE" => Self::DateTime,
            "INT" | "INTEGER" | "BIGINT" | "MEDIUMINT" | "SMALLINT" | "TINYINT" => Self::Integer,
            "REAL" | "DOUBLE" | "DOUBLE PRECISION" | "FLOAT" | "DECIMAL" | "NUMERIC" | "NUMBER"
            | "MONEY" => Self::Real,
            "BLOB" | "BINARY" | "VARBINARY" => Self::Blob,
            _ => Self::Text,
        }
    }

    /// Returns whether the type holds numbers.
    #[must_use]
    pub fn is_numeric(self) -> bool {
        matches!(self, Self::Integer | Self::Real)
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Null => "NULL",
            Self::Integer => "INTEGER",
            Self::Real => "REAL",
            Self::Text => "TEXT",
            Self::Blob => "BLOB",
            Self::Date => "DATE",
            Self::Time => "TIME",
            Self::DateTime => "DATETIME",
            Self::Bool => "BOOLEAN",
        };
        formatter.write_str(name)
    }
}

/// One SQL value: `NULL`, an integer, a real, text, or a byte string.
///
/// [`Value`] is plain owned data with no connection attached. Values are built
/// from Rust primitives and queried through exact accessors: [`Self::as_i64`]
/// returns `Some` only for [`Value::Integer`], never for text that happens to
/// contain digits. That rule keeps a database layer predictable across drivers
/// and avoids the implicit conversions of a dynamically typed variant.
///
/// Booleans are stored as integers, because SQL drivers disagree on whether
/// they have a native boolean class; [`Self::as_bool`] reads any non-zero
/// integer as `true`.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    /// The absent value.
    #[default]
    Null,
    /// A 64-bit signed integer.
    Integer(i64),
    /// A 64-bit IEEE-754 floating-point number.
    Real(f64),
    /// UTF-8 text.
    Text(String),
    /// A byte string.
    Blob(Vec<u8>),
}

impl Value {
    /// Returns the storage class of the value.
    #[must_use]
    pub fn data_type(&self) -> DataType {
        match self {
            Self::Null => DataType::Null,
            Self::Integer(_) => DataType::Integer,
            Self::Real(_) => DataType::Real,
            Self::Text(_) => DataType::Text,
            Self::Blob(_) => DataType::Blob,
        }
    }

    /// Returns whether the value is [`Value::Null`].
    #[must_use]
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Returns the integer, or `None` for every other variant.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns the real, or `None` for every other variant.
    ///
    /// Integers are not widened: a column that mixes `INTEGER` and `REAL`
    /// values should be normalized by the reader that owns the schema.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Real(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns the text, or `None` for every other variant.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }

    /// Returns the byte string, or `None` for every other variant.
    #[must_use]
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Blob(value) => Some(value),
            _ => None,
        }
    }

    /// Reads an integer as a boolean: zero is `false`, anything else is `true`.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        self.as_i64().map(|value| value != 0)
    }

    /// Takes the text out of the value, or returns `None` for every other
    /// variant.
    #[must_use]
    pub fn into_text(self) -> Option<String> {
        match self {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }

    /// Takes the byte string out of the value, or returns `None` for every
    /// other variant.
    #[must_use]
    pub fn into_blob(self) -> Option<Vec<u8>> {
        match self {
            Self::Blob(value) => Some(value),
            _ => None,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => formatter.write_str("NULL"),
            Self::Integer(value) => value.fmt(formatter),
            Self::Real(value) => value.fmt(formatter),
            Self::Text(value) => formatter.write_str(value),
            Self::Blob(value) => write!(formatter, "[{} bytes]", value.len()),
        }
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<i32> for Value {
    fn from(value: i32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<i16> for Value {
    fn from(value: i16) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<i8> for Value {
    fn from(value: i8) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<u32> for Value {
    fn from(value: u32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<u16> for Value {
    fn from(value: u16) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<u8> for Value {
    fn from(value: u8) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Self::Real(value)
    }
}

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Self::Real(f64::from(value))
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&String> for Value {
    fn from(value: &String) -> Self {
        Self::Text(value.clone())
    }
}

impl From<Vec<u8>> for Value {
    fn from(value: Vec<u8>) -> Self {
        Self::Blob(value)
    }
}

impl From<&[u8]> for Value {
    fn from(value: &[u8]) -> Self {
        Self::Blob(value.to_vec())
    }
}

impl<T> From<Option<T>> for Value
where
    T: Into<Self>,
{
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_types_map_to_affinities() {
        assert_eq!(DataType::from_declared("INTEGER"), DataType::Integer);
        assert_eq!(DataType::from_declared("bigint"), DataType::Integer);
        assert_eq!(DataType::from_declared("VARCHAR(64)"), DataType::Text);
        assert_eq!(DataType::from_declared(" DECIMAL(10, 2) "), DataType::Real);
        assert_eq!(DataType::from_declared("double precision"), DataType::Real);
        assert_eq!(DataType::from_declared("BLOB"), DataType::Blob);
        assert_eq!(DataType::from_declared("BOOLEAN"), DataType::Bool);
        assert_eq!(DataType::from_declared("TIMESTAMP"), DataType::DateTime);
        assert_eq!(DataType::from_declared(""), DataType::Null);
        assert_eq!(DataType::from_declared("JSON"), DataType::Text);
    }

    #[test]
    fn accessors_are_exact() {
        assert_eq!(Value::Integer(1).as_i64(), Some(1));
        assert_eq!(Value::Integer(1).as_str(), None);
        assert_eq!(Value::Text(String::from("1")).as_i64(), None);
        assert_eq!(Value::Real(1.5).as_f64(), Some(1.5));
        assert_eq!(Value::Real(1.5).as_i64(), None);
        assert_eq!(Value::Integer(2).as_bool(), Some(true));
        assert_eq!(Value::Integer(0).as_bool(), Some(false));
        assert!(Value::Null.is_null());
        assert_eq!(Value::Null.data_type(), DataType::Null);
    }

    #[test]
    fn primitives_convert_into_values() {
        assert_eq!(Value::from(true), Value::Integer(1));
        assert_eq!(Value::from(7_i8), Value::Integer(7));
        assert_eq!(Value::from(7_u16), Value::Integer(7));
        assert_eq!(Value::from(1.5_f32), Value::Real(1.5));
        assert_eq!(
            Value::from(String::from("text")),
            Value::Text(String::from("text"))
        );
        assert_eq!(
            Value::from(b"bytes".as_slice()).as_bytes(),
            Some(b"bytes".as_slice())
        );
        assert_eq!(Value::from(Option::<i32>::None), Value::Null);
        assert_eq!(Value::from(Some("text")), Value::Text(String::from("text")));
    }

    #[test]
    fn display_is_readable_for_table_cells() {
        assert_eq!(Value::Null.to_string(), "NULL");
        assert_eq!(Value::from(42_i32).to_string(), "42");
        assert_eq!(Value::from("cell").to_string(), "cell");
        assert_eq!(Value::Blob(vec![1, 2, 3]).to_string(), "[3 bytes]");
    }
}
