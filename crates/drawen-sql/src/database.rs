use std::fmt;

use crate::{
    ConnectOptions, Connection, Driver, ExecutionResult, Features, Index, Query, Record, Result,
    Value,
};

/// An open connection plus the driver metadata that outlives the driver value.
///
/// A database is the application's handle to one connection. It is `Send` but
/// not `Sync`; move it to a worker thread to run blocking queries. The driver
/// value itself does not need to be kept alive: [`Self::open`] copies its name
/// and capabilities.
pub struct Database {
    connection: Box<dyn Connection>,
    driver_name: String,
    features: Features,
}

impl Database {
    /// Opens a connection with `driver` and `options`.
    ///
    /// # Errors
    ///
    /// Returns whatever [`Driver::open`] reports.
    pub fn open(driver: &dyn Driver, options: &ConnectOptions) -> Result<Self> {
        let connection = driver.open(options)?;
        Ok(Self::from_parts(
            connection,
            driver.name(),
            driver.features(),
        ))
    }

    /// Wraps an existing connection with unknown driver metadata.
    ///
    /// This is the entry point for tests and for an application that builds a
    /// connection by hand. Prefer [`Self::open`] so [`Self::driver_name`] and
    /// [`Self::features`] are accurate.
    #[must_use]
    pub fn from_connection(connection: Box<dyn Connection>) -> Self {
        Self::from_parts(connection, "", Features::empty())
    }

    /// Wraps an existing connection and records the driver metadata.
    #[must_use]
    pub fn from_parts(
        connection: Box<dyn Connection>,
        driver_name: impl Into<String>,
        features: Features,
    ) -> Self {
        Self {
            connection,
            driver_name: driver_name.into(),
            features,
        }
    }

    /// Returns the name of the driver that opened the connection.
    #[must_use]
    pub fn driver_name(&self) -> &str {
        &self.driver_name
    }

    /// Returns the driver's capabilities.
    #[must_use]
    pub fn features(&self) -> Features {
        self.features
    }

    /// Prepares `sql` for binding and execution.
    ///
    /// # Errors
    ///
    /// Returns a statement error when the engine rejects the statement.
    pub fn prepare(&mut self, sql: &str) -> Result<Query> {
        Ok(Query::new(self.connection.prepare(sql)?))
    }

    /// Prepares `sql`, an alias for [`Self::prepare`].
    ///
    /// # Errors
    ///
    /// Returns a statement error when the engine rejects the statement.
    pub fn query(&mut self, sql: &str) -> Result<Query> {
        self.prepare(sql)
    }

    /// Prepares, binds, and executes `sql` in one call.
    ///
    /// Parameters are zero-based and positional. Use [`Self::prepare`] when a
    /// statement is executed repeatedly or needs named binding.
    ///
    /// # Errors
    ///
    /// Returns a statement error when preparing, binding, or executing fails.
    pub fn execute(&mut self, sql: &str, parameters: &[Value]) -> Result<ExecutionResult> {
        self.connection.execute(sql, parameters)
    }

    /// Lists the user-visible table names.
    ///
    /// # Errors
    ///
    /// Returns an error when the driver cannot list tables.
    pub fn tables(&mut self) -> Result<Vec<String>> {
        self.connection.tables()
    }

    /// Returns the columns of `table` with empty values.
    ///
    /// # Errors
    ///
    /// Returns an error when the driver cannot describe the table.
    pub fn schema(&mut self, table: &str) -> Result<Record> {
        self.connection.schema(table)
    }

    /// Returns the primary key of `table`.
    ///
    /// # Errors
    ///
    /// Returns an error when the driver cannot describe the key.
    pub fn primary_index(&mut self, table: &str) -> Result<Index> {
        self.connection.primary_index(table)
    }

    /// Begins a transaction.
    ///
    /// Transactions are explicit rather than guarded by a RAII value: a guard
    /// that borrows the database would prevent preparing statements inside the
    /// transaction. Always pair `begin_transaction` with [`Self::commit`] or
    /// [`Self::rollback`] on every path, including error paths.
    ///
    /// # Errors
    ///
    /// Returns an error when the driver cannot start a transaction.
    pub fn begin_transaction(&mut self) -> Result<()> {
        self.connection.begin_transaction()
    }

    /// Commits the active transaction.
    ///
    /// # Errors
    ///
    /// Returns an error when the driver cannot commit.
    pub fn commit(&mut self) -> Result<()> {
        self.connection.commit()
    }

    /// Rolls back the active transaction.
    ///
    /// # Errors
    ///
    /// Returns an error when the driver cannot roll back.
    pub fn rollback(&mut self) -> Result<()> {
        self.connection.rollback()
    }

    /// Returns whether the connection can still be used.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.connection.is_open()
    }

    /// Closes the connection.
    pub fn close(&mut self) {
        self.connection.close();
    }
}

impl fmt::Debug for Database {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Database")
            .field("driver", &self.driver_name)
            .field("features", &self.features)
            .field("open", &self.connection.is_open())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    #[test]
    fn debug_reports_driver_metadata_without_revealing_a_connection() {
        let database =
            Database::from_parts(Box::new(NullConnection), "null", Features::TRANSACTIONS);
        let text = format!("{database:?}");
        assert!(text.contains("driver: \"null\""));
        assert!(text.contains("transactions"));
        assert!(!text.contains("password"));
    }

    struct NullConnection;

    impl Connection for NullConnection {
        fn is_open(&self) -> bool {
            true
        }

        fn close(&mut self) {}

        fn prepare(&mut self, _sql: &str) -> Result<Box<dyn crate::Statement>> {
            Err(Error::unsupported("statements"))
        }
    }
}
