use std::fmt;

/// The stage at which a SQL operation failed.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ErrorKind {
    /// Opening, closing, or using a connection failed.
    Connection,
    /// Preparing, binding, or executing a statement failed.
    Statement,
    /// Beginning, committing, or rolling back a transaction failed.
    Transaction,
    /// The driver cannot do what the caller asked, such as named binding.
    Unsupported,
    /// The connection options or driver registration is invalid.
    Configuration,
    /// The driver reported a failure that does not fit another kind.
    #[default]
    Unknown,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Connection => "connection",
            Self::Statement => "statement",
            Self::Transaction => "transaction",
            Self::Unsupported => "unsupported",
            Self::Configuration => "configuration",
            Self::Unknown => "unknown",
        };
        formatter.write_str(name)
    }
}

/// A driver-neutral SQL error.
///
/// An error keeps three texts apart, following the shape of Qt's `QSqlError`:
///
/// - the driver text describes the failed operation, such as
///   `"cannot prepare statement"`;
/// - the database text is the message the server or engine produced;
/// - the native code is the engine's own error number or code, as text.
///
/// The separation matters in a UI: the driver text is safe to show as a short
/// summary, while the database and native texts go into a details pane.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Error {
    kind: ErrorKind,
    driver_text: String,
    database_text: Option<String>,
    native_code: Option<String>,
}

impl Error {
    /// Creates an error with a driver text.
    #[must_use]
    pub fn new(kind: ErrorKind, driver_text: impl Into<String>) -> Self {
        Self {
            kind,
            driver_text: driver_text.into(),
            database_text: None,
            native_code: None,
        }
    }

    /// Creates a connection error.
    #[must_use]
    pub fn connection(driver_text: impl Into<String>) -> Self {
        Self::new(ErrorKind::Connection, driver_text)
    }

    /// Creates a statement error.
    #[must_use]
    pub fn statement(driver_text: impl Into<String>) -> Self {
        Self::new(ErrorKind::Statement, driver_text)
    }

    /// Creates a transaction error.
    #[must_use]
    pub fn transaction(driver_text: impl Into<String>) -> Self {
        Self::new(ErrorKind::Transaction, driver_text)
    }

    /// Creates an error for a feature the driver does not implement.
    #[must_use]
    pub fn unsupported(feature: impl fmt::Display) -> Self {
        Self::new(
            ErrorKind::Unsupported,
            format!("{feature} is not supported"),
        )
    }

    /// Creates a configuration error.
    #[must_use]
    pub fn configuration(driver_text: impl Into<String>) -> Self {
        Self::new(ErrorKind::Configuration, driver_text)
    }

    /// Attaches the engine's own message.
    #[must_use]
    pub fn with_database_text(mut self, database_text: impl Into<String>) -> Self {
        self.database_text = Some(database_text.into());
        self
    }

    /// Attaches the engine's own error code or number.
    #[must_use]
    pub fn with_native_code(mut self, native_code: impl Into<String>) -> Self {
        self.native_code = Some(native_code.into());
        self
    }

    /// Returns the failure stage.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Returns the driver's description of the failed operation.
    #[must_use]
    pub fn driver_text(&self) -> &str {
        &self.driver_text
    }

    /// Returns the engine's message, if the driver supplied one.
    #[must_use]
    pub fn database_text(&self) -> Option<&str> {
        self.database_text.as_deref()
    }

    /// Returns the engine's error code or number, if the driver supplied one.
    #[must_use]
    pub fn native_code(&self) -> Option<&str> {
        self.native_code.as_deref()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} error: {}", self.kind, self.driver_text)?;
        if let Some(database_text) = &self.database_text {
            write!(formatter, " ({database_text})")?;
        }
        if let Some(native_code) = &self.native_code {
            write!(formatter, " [{native_code}]")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

/// The result type used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_keeps_its_texts_separate() {
        let error = Error::statement("cannot prepare statement")
            .with_database_text("no such table: people")
            .with_native_code("1");

        assert_eq!(error.kind(), ErrorKind::Statement);
        assert_eq!(error.driver_text(), "cannot prepare statement");
        assert_eq!(error.database_text(), Some("no such table: people"));
        assert_eq!(error.native_code(), Some("1"));
        assert_eq!(
            error.to_string(),
            "statement error: cannot prepare statement (no such table: people) [1]"
        );
    }

    #[test]
    fn unsupported_errors_name_the_feature() {
        let error = Error::unsupported("named placeholders");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.driver_text(), "named placeholders is not supported");
    }
}
