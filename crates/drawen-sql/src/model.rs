use crate::{Database, Error, Query, Record, Result, Value};

/// An owned snapshot of a `SELECT`: its columns and at most a fixed number of
/// rows.
///
/// A [`QueryModel`] is ordinary data, not a widget or a live cursor. Build it
/// on a worker thread, send it to the UI thread, and feed `columns()` and
/// `rows()` into a `VirtualTable` or another data-driven widget. This is the
/// Drawen counterpart of Qt's `QSqlQueryModel`, minus the item-model
/// inheritance: the application still owns the table state.
///
/// The model never grows without a bound. [`Self::fetch`] takes a row limit so
/// a mistake cannot materialize a million rows on the UI thread; the
/// [`Self::is_truncated`] flag reports when the limit was reached.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryModel {
    columns: Record,
    rows: Vec<Record>,
    truncated: bool,
}

impl QueryModel {
    /// Prepares, executes, and reads `sql`, keeping at most `row_limit` rows.
    ///
    /// # Errors
    ///
    /// Returns a statement error when preparing or executing fails, or when the
    /// statement does not produce rows.
    pub fn fetch(database: &mut Database, sql: &str, row_limit: usize) -> Result<Self> {
        let mut query = database.prepare(sql)?;
        query.execute()?;
        Self::from_query(&mut query, row_limit)
    }

    /// Reads the result of an executed query, keeping at most `row_limit`
    /// rows.
    ///
    /// The query is executed when it has not been executed yet. Reading starts
    /// at the cursor's current row, so a caller that already consumed rows gets
    /// a model of the remainder.
    ///
    /// # Errors
    ///
    /// Returns a statement error when executing fails, when the statement does
    /// not produce rows, or when reading a row fails.
    pub fn from_query(query: &mut Query, row_limit: usize) -> Result<Self> {
        if !query.is_executed() {
            query.execute()?;
        }
        if !query.is_select() {
            return Err(Error::statement(
                "the statement does not produce a result set",
            ));
        }

        let columns = query.record().schema_only();
        let mut rows = Vec::new();
        while rows.len() < row_limit && query.next()? {
            rows.push(query.record().clone());
        }
        let truncated = rows.len() == row_limit;
        Ok(Self {
            columns,
            rows,
            truncated,
        })
    }

    /// Returns the column metadata in result order.
    #[must_use]
    pub fn columns(&self) -> &Record {
        &self.columns
    }

    /// Returns the column names in result order.
    pub fn column_names(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.columns.field_names()
    }

    /// Returns the number of columns.
    #[must_use]
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// Returns the rows in result order.
    #[must_use]
    pub fn rows(&self) -> &[Record] {
        &self.rows
    }

    /// Returns the row at `index`.
    #[must_use]
    pub fn row(&self, index: usize) -> Option<&Record> {
        self.rows.get(index)
    }

    /// Returns the value at `row` and `column`.
    #[must_use]
    pub fn value(&self, row: usize, column: usize) -> Option<&Value> {
        self.rows.get(row)?.value(column)
    }

    /// Returns the value of the column called `name`, ignoring ASCII case.
    #[must_use]
    pub fn value_by_name(&self, row: usize, name: &str) -> Option<&Value> {
        self.rows.get(row)?.value_by_name(name)
    }

    /// Returns the number of rows in the snapshot.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Returns whether the snapshot has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Returns whether the snapshot stopped at the row limit.
    ///
    /// A `true` value means the query may have more rows; when the result set
    /// happens to be exactly `row_limit` rows long, it may also be complete.
    /// The model never reads past the limit to tell the two apart, so the
    /// query's cursor stays where the caller expects it.
    #[must_use]
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Returns the rows in result order and consumes the model.
    #[must_use]
    pub fn into_rows(self) -> Vec<Record> {
        self.rows
    }
}
