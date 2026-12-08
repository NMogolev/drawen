//! Integration tests that drive the `GlueSQL` backend through `drawen-sql`.

use drawen_sql::{ConnectOptions, DataType, Database, ErrorKind, Features, SortOrder, Value};
use drawen_sql_gluesql::GlueDriver;

fn open() -> Database {
    Database::open(&GlueDriver::new(), &ConnectOptions::new(":memory:"))
        .expect("the in-memory GlueSQL driver opens")
}

fn create_people(database: &mut Database) {
    database
        .execute(
            "CREATE TABLE people (id INT PRIMARY KEY, name TEXT NOT NULL, age INT)",
            &[],
        )
        .expect("the table is created");
}

#[test]
fn driver_reports_its_name_and_honest_capabilities() {
    let database = open();
    assert_eq!(database.driver_name(), "gluesql-memory");
    assert!(database.is_open());

    let features = database.features();
    assert!(features.contains(Features::PREPARED_QUERIES));
    assert!(features.contains(Features::POSITIONAL_PLACEHOLDERS));
    assert!(features.contains(Features::BLOBS));
    assert!(!features.contains(Features::NAMED_PLACEHOLDERS));
    assert!(!features.contains(Features::LAST_INSERT_ID));
    assert!(!features.contains(Features::TRANSACTIONS));
}

#[test]
fn an_empty_database_name_is_treated_as_memory() {
    let database = Database::open(&GlueDriver::new(), &ConnectOptions::new(""))
        .expect("an empty name selects the in-memory database");
    assert_eq!(database.driver_name(), "gluesql-memory");
}

#[test]
fn non_memory_targets_are_rejected() {
    let driver = GlueDriver::new();
    let error = Database::open(&driver, &ConnectOptions::new("app.db"))
        .expect_err("a file path is not an in-memory database");
    assert_eq!(error.kind(), ErrorKind::Configuration);
    assert!(error.driver_text().contains(":memory:"));

    let error = Database::open(
        &driver,
        &ConnectOptions::new(":memory:").with_host("localhost"),
    )
    .expect_err("the memory backend has no host");
    assert_eq!(error.kind(), ErrorKind::Configuration);

    let error = Database::open(
        &driver,
        &ConnectOptions::new(":memory:").with_option("mode", "rw"),
    )
    .expect_err("unknown options are reported");
    assert_eq!(error.kind(), ErrorKind::Configuration);
    assert!(error.driver_text().contains("mode"));
}

#[test]
fn ddl_and_bound_inserts_round_trip() {
    let mut database = open();
    create_people(&mut database);

    let result = database
        .execute(
            "INSERT INTO people (id, name, age) VALUES (?, ?, ?)",
            &[Value::from(1_i64), Value::from("Ada"), Value::from(36_i64)],
        )
        .expect("the row is inserted");
    assert_eq!(result.affected_rows(), 1);

    database
        .execute(
            "INSERT INTO people VALUES (?, ?, ?)",
            &[Value::from(2_i64), Value::from("Grace"), Value::Null],
        )
        .expect("a NULL is inserted");

    let mut query = database
        .prepare("SELECT name FROM people WHERE id = ?")
        .expect("the query parses");
    assert_eq!(query.parameter_count(), 1);
    query.bind(0, 2_i64).expect("the parameter binds");
    query.execute().expect("the query runs");

    assert!(query.is_select());
    assert!(query.next().expect("the row reads"));
    assert_eq!(
        query.value_by_name("name"),
        Some(&Value::Text("Grace".to_owned()))
    );
    assert!(!query.next().expect("the cursor ends"));
}

#[test]
fn updates_and_deletes_report_affected_rows() {
    let mut database = open();
    create_people(&mut database);
    database
        .execute(
            "INSERT INTO people VALUES (?, ?, ?)",
            &[Value::from(1_i64), Value::from("Ada"), Value::from(36_i64)],
        )
        .expect("the row is inserted");

    let updated = database
        .execute(
            "UPDATE people SET age = ? WHERE id = ?",
            &[Value::from(37_i64), Value::from(1_i64)],
        )
        .expect("the row updates");
    assert_eq!(updated.affected_rows(), 1);

    let deleted = database
        .execute("DELETE FROM people WHERE id = ?", &[Value::from(1_i64)])
        .expect("the row deletes");
    assert_eq!(deleted.affected_rows(), 1);
}

#[test]
fn a_select_describes_its_columns_before_the_first_row() {
    let mut database = open();
    create_people(&mut database);

    let mut query = database
        .prepare("SELECT id, name FROM people")
        .expect("the query parses");
    query.execute().expect("the query runs");

    let header = query.record();
    assert_eq!(header.field_names().collect::<Vec<_>>(), ["id", "name"]);
    assert!(header.values().all(Value::is_null));

    assert!(!query.next().expect("there are no rows"));
    assert!(!query.next().expect("the cursor stays at the end"));
}

#[test]
fn schema_tables_and_primary_key_describe_the_table() {
    let mut database = open();
    create_people(&mut database);

    let tables = database.tables().expect("tables are listed");
    assert!(
        tables
            .iter()
            .any(|table| table.eq_ignore_ascii_case("people")),
        "{tables:?}"
    );

    let schema = database.schema("people").expect("the schema is read");
    assert_eq!(schema.len(), 3);
    assert_eq!(
        schema.field_names().collect::<Vec<_>>(),
        ["id", "name", "age"]
    );
    assert!(schema.values().all(Value::is_null));
    assert_eq!(
        schema.field_by_name("id").map(drawen_sql::Field::data_type),
        Some(DataType::Integer)
    );
    assert_eq!(
        schema
            .field_by_name("name")
            .map(drawen_sql::Field::data_type),
        Some(DataType::Text)
    );
    assert!(
        schema
            .field_by_name("name")
            .is_some_and(drawen_sql::Field::is_required)
    );

    let index = database
        .primary_index("people")
        .expect("the primary key is read");
    assert_eq!(index.len(), 1);
    assert!(index.is_unique());
    assert_eq!(index.field(0).map(drawen_sql::Field::name), Some("id"));
    assert_eq!(index.order(0), SortOrder::Ascending);
}

#[test]
fn blobs_round_trip_without_text_conversion() {
    let mut database = open();
    database
        .execute("CREATE TABLE assets (id INT PRIMARY KEY, data BYTEA)", &[])
        .expect("the table is created");
    let bytes = vec![0_u8, 1, 2, 254, 255];
    database
        .execute(
            "INSERT INTO assets VALUES (?, ?)",
            &[Value::from(1_i64), Value::Blob(bytes.clone())],
        )
        .expect("the blob is inserted");

    let mut query = database
        .prepare("SELECT data FROM assets WHERE id = ?")
        .expect("the query parses");
    query.bind(0, 1_i64).expect("the parameter binds");
    query.execute().expect("the query runs");
    assert!(query.next().expect("the row reads"));
    assert_eq!(query.value_by_name("data"), Some(&Value::Blob(bytes)));
}

#[test]
fn booleans_reals_and_nulls_map_to_drawen_values() {
    let mut database = open();
    database
        .execute(
            "CREATE TABLE samples (id INT PRIMARY KEY, active BOOLEAN, ratio FLOAT)",
            &[],
        )
        .expect("the table is created");
    // `drawen-sql` has no boolean storage class, so booleans are written as SQL
    // literals and read back as the integers 1 and 0.
    database
        .execute(
            "INSERT INTO samples VALUES (?, TRUE, ?)",
            &[Value::from(1_i64), Value::Real(1.5)],
        )
        .expect("the row is inserted");
    database
        .execute(
            "INSERT INTO samples VALUES (?, NULL, NULL)",
            &[Value::from(2_i64)],
        )
        .expect("the null row is inserted");

    let mut query = database
        .prepare("SELECT active, ratio FROM samples ORDER BY id")
        .expect("the query parses");
    query.execute().expect("the query runs");

    assert!(query.next().expect("the first row reads"));
    assert_eq!(query.value_by_name("active"), Some(&Value::Integer(1)));
    assert_eq!(query.value_by_name("ratio"), Some(&Value::Real(1.5)));

    assert!(query.next().expect("the second row reads"));
    assert_eq!(query.value_by_name("active"), Some(&Value::Null));
    assert_eq!(query.value_by_name("ratio"), Some(&Value::Null));
}

#[test]
fn decimals_are_reported_and_read_as_text() {
    let mut database = open();
    let mut query = database
        .prepare("SELECT CAST(1.5 AS DECIMAL) AS amount")
        .expect("the query parses");
    query.execute().expect("the query runs");
    assert!(query.next().expect("the row reads"));
    assert_eq!(
        query.value_by_name("amount"),
        Some(&Value::Text("1.5".to_owned()))
    );
    assert_eq!(
        query.record().field(0).map(drawen_sql::Field::data_type),
        Some(DataType::Text)
    );
}

#[test]
fn a_prepared_statement_runs_many_times() {
    let mut database = open();
    create_people(&mut database);

    let mut insert = database
        .prepare("INSERT INTO people VALUES (?, ?, ?)")
        .expect("the statement parses");
    for (id, name) in [(1_i64, "Ada"), (2, "Grace")] {
        insert
            .bind_all([Value::from(id), Value::from(name), Value::Null])
            .expect("the parameters bind");
        insert.execute().expect("the statement runs");
        assert_eq!(insert.affected_rows(), 1);
    }

    let mut count = database
        .prepare("SELECT COUNT(*) AS total FROM people")
        .expect("the query parses");
    count.execute().expect("the query runs");
    assert!(count.next().expect("the row reads"));
    assert_eq!(count.value_by_name("total"), Some(&Value::Integer(2)));
}

#[test]
fn binding_an_unknown_parameter_is_a_statement_error() {
    let mut database = open();
    create_people(&mut database);

    let mut query = database
        .prepare("SELECT name FROM people WHERE id = ?")
        .expect("the query parses");
    let error = query.bind(4, 1_i64).expect_err("the index is out of range");
    assert_eq!(error.kind(), ErrorKind::Statement);
    assert!(error.driver_text().contains("out of range"));
}

#[test]
fn executing_without_binding_every_parameter_is_a_statement_error() {
    let mut database = open();
    create_people(&mut database);

    let mut query = database
        .prepare("INSERT INTO people VALUES (?, ?, ?)")
        .expect("the query parses");
    let error = query.execute().expect_err("a parameter is missing");
    assert_eq!(error.kind(), ErrorKind::Statement);
    assert!(error.driver_text().contains("not bound"));
}

#[test]
fn several_statements_in_one_prepare_are_rejected() {
    let mut database = open();
    let error = database
        .prepare("CREATE TABLE a (id INT); CREATE TABLE b (id INT)")
        .expect_err("only one statement is allowed");
    assert_eq!(error.kind(), ErrorKind::Statement);
}

#[test]
fn a_prepared_query_outlives_the_database_borrow() {
    let mut database = open();
    create_people(&mut database);
    database
        .execute(
            "INSERT INTO people VALUES (?, ?, ?)",
            &[Value::from(1_i64), Value::from("Ada"), Value::from(36_i64)],
        )
        .expect("the row is inserted");

    let mut query = database
        .prepare("SELECT name FROM people")
        .expect("the query parses");
    database.close();
    drop(database);

    query
        .execute()
        .expect("the statement keeps the engine alive");
    assert!(query.next().expect("the row reads"));
    assert_eq!(
        query.value_by_name("name"),
        Some(&Value::Text("Ada".to_owned()))
    );
}

#[test]
fn closing_twice_is_allowed_and_use_after_close_fails() {
    let mut database = open();
    database.close();
    database.close();
    assert!(!database.is_open());

    let error = database
        .prepare("SELECT 1")
        .expect_err("a closed connection cannot prepare");
    assert_eq!(error.kind(), ErrorKind::Connection);
}

#[test]
fn errors_from_the_engine_keep_the_database_text() {
    let mut database = open();
    let error = database
        .execute("SELECT * FROM missing_table", &[])
        .expect_err("the table does not exist");
    assert_eq!(error.kind(), ErrorKind::Statement);
    assert!(
        error.database_text().is_some_and(|text| !text.is_empty()),
        "{error:?}"
    );
}
