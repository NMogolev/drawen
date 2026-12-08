//! Contract tests for the driver, query, and snapshot surface.

use std::collections::BTreeMap;

use drawen_sql::{
    ConnectOptions, Connection, DataType, Database, Driver, ErrorKind, Features, Field, Index,
    QueryModel, Record, Result, SortOrder, Statement, Value,
};

const PEOPLE: [(&str, i32, Option<&str>); 3] = [
    ("Ada", 1, None),
    ("Grace", 2, Some("COBOL")),
    ("Linus", 3, Some("Linux")),
];

fn people() -> Vec<Record> {
    PEOPLE
        .into_iter()
        .map(|(name, id, project)| {
            let mut record = Record::from_columns([
                ("id", DataType::Integer),
                ("name", DataType::Text),
                ("project", DataType::Text),
            ]);
            record.set_value(0, id);
            record.set_value(1, name);
            record.set_value(2, project);
            record
        })
        .collect()
}

struct TestDriver {
    features: Features,
}

impl Driver for TestDriver {
    fn name(&self) -> &'static str {
        "test"
    }

    fn features(&self) -> Features {
        self.features
    }

    fn open(&self, options: &ConnectOptions) -> Result<Box<dyn Connection>> {
        if options.database() == "missing" {
            return Err(drawen_sql::Error::connection("cannot open database")
                .with_database_text("no such file")
                .with_native_code("14"));
        }
        Ok(Box::new(TestConnection {
            open: true,
            begun: false,
            rows: people(),
        }))
    }
}

struct TestConnection {
    open: bool,
    begun: bool,
    rows: Vec<Record>,
}

impl Connection for TestConnection {
    fn is_open(&self) -> bool {
        self.open
    }

    fn close(&mut self) {
        self.open = false;
    }

    fn prepare(&mut self, sql: &str) -> Result<Box<dyn Statement>> {
        if sql.contains("syntax error") {
            return Err(drawen_sql::Error::statement("cannot prepare statement")
                .with_database_text("syntax error near FROM")
                .with_native_code("1"));
        }
        let is_select = sql.trim_start().to_ascii_uppercase().starts_with("SELECT");
        let columns = if is_select {
            self.rows[0].schema_only()
        } else {
            Record::new()
        };
        Ok(Box::new(TestStatement {
            is_select,
            filter_id: sql.to_ascii_lowercase().contains("id ="),
            columns: columns.clone(),
            current: columns,
            rows: self.rows.clone(),
            cursor: 0,
            active: false,
            named: BTreeMap::new(),
            positional: Vec::new(),
        }))
    }

    fn execute(&mut self, sql: &str, _parameters: &[Value]) -> Result<drawen_sql::ExecutionResult> {
        if sql.contains("syntax error") {
            return Err(drawen_sql::Error::statement("cannot execute statement"));
        }
        Ok(drawen_sql::ExecutionResult::new(3, Some(42)))
    }

    fn tables(&mut self) -> Result<Vec<String>> {
        Ok(vec![String::from("people")])
    }

    fn schema(&mut self, table: &str) -> Result<Record> {
        if table == "people" {
            return Ok(self.rows[0].schema_only());
        }
        Err(drawen_sql::Error::statement("no such table").with_database_text(table))
    }

    fn primary_index(&mut self, table: &str) -> Result<Index> {
        if table != "people" {
            return Err(drawen_sql::Error::statement("no such table"));
        }
        let mut index = Index::new("people_pkey");
        index.set_unique(true);
        index.append(Field::new("id", DataType::Integer), SortOrder::Ascending);
        Ok(index)
    }

    fn begin_transaction(&mut self) -> Result<()> {
        if self.begun {
            return Err(drawen_sql::Error::transaction(
                "a transaction is already active",
            ));
        }
        self.begun = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<()> {
        if !self.begun {
            return Err(drawen_sql::Error::transaction("no active transaction"));
        }
        self.begun = false;
        Ok(())
    }

    fn rollback(&mut self) -> Result<()> {
        self.begun = false;
        Ok(())
    }
}

struct TestStatement {
    is_select: bool,
    filter_id: bool,
    columns: Record,
    rows: Vec<Record>,
    current: Record,
    cursor: usize,
    active: bool,
    named: BTreeMap<String, Value>,
    positional: Vec<Value>,
}

impl Statement for TestStatement {
    fn parameter_count(&self) -> usize {
        2
    }

    fn bind(&mut self, index: usize, value: Value) -> Result<()> {
        if index >= self.parameter_count() {
            return Err(drawen_sql::Error::statement(format!(
                "parameter index {index} is out of range"
            )));
        }
        if self.positional.len() <= index {
            self.positional.resize(index + 1, Value::Null);
        }
        self.positional[index] = value;
        Ok(())
    }

    fn bind_value(&mut self, name: &str, value: Value) -> Result<()> {
        if !self.columns.contains(name) {
            return Err(
                drawen_sql::Error::statement("unknown placeholder").with_database_text(name)
            );
        }
        self.named.insert(name.to_ascii_lowercase(), value);
        Ok(())
    }

    fn execute(&mut self) -> Result<()> {
        self.cursor = 0;
        self.active = true;
        self.current = self.columns.clone();
        Ok(())
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn is_select(&self) -> bool {
        self.is_select
    }

    fn next(&mut self) -> Result<bool> {
        if !self.active {
            return Err(drawen_sql::Error::statement("statement is not active"));
        }
        let wanted_id = if self.filter_id {
            self.named
                .get("id")
                .and_then(Value::as_i64)
                .or_else(|| self.positional.first().and_then(Value::as_i64))
        } else {
            None
        };
        while self.cursor < self.rows.len() {
            let row = self.rows[self.cursor].clone();
            self.cursor += 1;
            if let Some(wanted_id) = wanted_id
                && row.value_by_name("id").and_then(Value::as_i64) != Some(wanted_id)
            {
                continue;
            }
            self.current = row;
            return Ok(true);
        }
        Ok(false)
    }

    fn record(&self) -> &Record {
        &self.current
    }

    fn affected_rows(&self) -> u64 {
        if self.is_select { 0 } else { 3 }
    }

    fn last_insert_id(&self) -> Option<i64> {
        if self.is_select { None } else { Some(42) }
    }
}

fn driver() -> TestDriver {
    TestDriver {
        features: Features::TRANSACTIONS
            | Features::PREPARED_QUERIES
            | Features::POSITIONAL_PLACEHOLDERS
            | Features::NAMED_PLACEHOLDERS
            | Features::LAST_INSERT_ID
            | Features::BLOBS,
    }
}

fn open() -> Result<Database> {
    Database::open(&driver(), &ConnectOptions::new("test"))
}

#[test]
fn open_forwards_driver_metadata_and_close() -> Result<()> {
    let mut database = open()?;
    assert_eq!(database.driver_name(), "test");
    assert!(database.features().contains(Features::TRANSACTIONS));
    assert!(database.is_open());
    database.close();
    assert!(!database.is_open());
    Ok(())
}

#[test]
fn open_error_keeps_the_database_text() {
    let error = Database::open(&driver(), &ConnectOptions::new("missing"))
        .expect_err("the test driver refuses this database");
    assert_eq!(error.kind(), ErrorKind::Connection);
    assert_eq!(error.database_text(), Some("no such file"));
    assert_eq!(error.native_code(), Some("14"));
}

#[test]
fn prepare_error_carries_engine_details() {
    let mut database = open().expect("the connection opens");
    let error = database
        .prepare("syntax error")
        .expect_err("the statement is rejected");
    assert_eq!(error.kind(), ErrorKind::Statement);
    assert_eq!(error.database_text(), Some("syntax error near FROM"));
    assert_eq!(error.native_code(), Some("1"));
}

#[test]
fn named_binding_filters_and_iterates() -> Result<()> {
    let mut database = open()?;
    let mut query = database.prepare("SELECT id, name FROM people WHERE id = :id")?;
    assert_eq!(query.parameter_count(), 2);
    assert!(!query.is_executed());
    assert!(query.next().is_err());

    query.bind_value("id", 2_i32)?.execute()?;
    assert!(query.is_executed());
    assert!(query.is_active());
    assert!(query.is_select());

    assert!(query.next()?);
    assert_eq!(query.value(0).and_then(Value::as_i64), Some(2));
    assert_eq!(
        query.value_by_name("NAME").and_then(Value::as_str),
        Some("Grace")
    );
    assert!(!query.next()?);
    Ok(())
}

#[test]
fn positional_binding_is_zero_based() -> Result<()> {
    let mut database = open()?;
    let mut query = database.prepare("SELECT id, name FROM people WHERE id = ?")?;
    query.bind(0, 3_i32)?.execute()?;
    assert!(query.next()?);
    assert_eq!(
        query.value_by_name("name").and_then(Value::as_str),
        Some("Linus")
    );
    assert!(!query.next()?);
    Ok(())
}

#[test]
fn binding_reports_bad_positions_and_names() -> Result<()> {
    let mut database = open()?;
    let mut query = database.prepare("SELECT id FROM people WHERE id = :id")?;

    let position = query.bind(9, 1_i32).expect_err("the position is too large");
    assert_eq!(position.kind(), ErrorKind::Statement);

    let name = query
        .bind_value("missing", 1_i32)
        .expect_err("the placeholder is unknown");
    assert_eq!(name.kind(), ErrorKind::Statement);
    assert_eq!(name.database_text(), Some("missing"));
    Ok(())
}

#[test]
fn collect_records_reads_the_rest_of_the_cursor() -> Result<()> {
    let mut database = open()?;
    let mut query = database.prepare("SELECT id, name FROM people")?;
    query.execute()?;
    assert!(query.next()?);
    let records = query.collect_records()?;
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0].value_by_name("name").and_then(Value::as_str),
        Some("Grace")
    );
    Ok(())
}

#[test]
fn one_shot_execution_reports_rows_and_ids() -> Result<()> {
    let mut database = open()?;
    let result = database.execute("UPDATE people SET name = 'x'", &[])?;
    assert_eq!(result.affected_rows(), 3);
    assert_eq!(result.last_insert_id(), Some(42));

    let result = database.execute(
        "INSERT INTO people (name) VALUES (?)",
        &[Value::from("Ada")],
    )?;
    assert_eq!(result.affected_rows(), 3);
    Ok(())
}

#[test]
fn schema_and_index_come_from_the_driver() -> Result<()> {
    let mut database = open()?;
    assert_eq!(database.tables()?, vec![String::from("people")]);

    let schema = database.schema("people")?;
    assert_eq!(schema.len(), 3);
    assert_eq!(
        schema.field_names().collect::<Vec<_>>(),
        ["id", "name", "project"]
    );
    assert!(schema.values().all(Value::is_null));

    let index = database.primary_index("people")?;
    assert_eq!(index.name(), "people_pkey");
    assert!(index.is_unique());
    assert_eq!(index.field_names().collect::<Vec<_>>(), ["id"]);
    Ok(())
}

#[test]
fn transactions_are_explicit() -> Result<()> {
    let mut database = open()?;
    assert!(database.commit().is_err());
    database.begin_transaction()?;
    assert!(database.begin_transaction().is_err());
    database.commit()?;

    database.begin_transaction()?;
    database.rollback()?;
    Ok(())
}

#[test]
fn query_model_caps_rows_and_reports_truncation() -> Result<()> {
    let mut database = open()?;
    let model = QueryModel::fetch(&mut database, "SELECT id, name FROM people", 2)?;

    assert_eq!(model.column_count(), 3);
    assert_eq!(
        model.column_names().collect::<Vec<_>>(),
        ["id", "name", "project"]
    );
    assert_eq!(model.len(), 2);
    assert!(model.is_truncated());
    assert_eq!(
        model.value_by_name(1, "name").and_then(Value::as_str),
        Some("Grace")
    );
    assert_eq!(model.value(0, 9), None);
    assert_eq!(model.row(9), None);
    Ok(())
}

#[test]
fn query_model_without_a_limit_reads_everything() -> Result<()> {
    let mut database = open()?;
    let model = QueryModel::fetch(&mut database, "SELECT id, name FROM people", 100)?;
    assert_eq!(model.len(), 3);
    assert!(!model.is_truncated());
    assert_eq!(model.into_rows().len(), 3);
    Ok(())
}

#[test]
fn query_model_rejects_statements_without_a_result_set() -> Result<()> {
    let mut database = open()?;
    let error = QueryModel::fetch(&mut database, "UPDATE people SET name = 'x'", 10)
        .expect_err("a non-select has no columns");
    assert_eq!(error.kind(), ErrorKind::Statement);
    Ok(())
}

#[test]
fn query_model_reads_from_a_partially_consumed_query() -> Result<()> {
    let mut database = open()?;
    let mut query = database.prepare("SELECT id, name FROM people")?;
    query.execute()?;
    assert!(query.next()?);

    let model = QueryModel::from_query(&mut query, 10)?;
    assert_eq!(model.len(), 2);
    assert!(!model.is_truncated());
    Ok(())
}
