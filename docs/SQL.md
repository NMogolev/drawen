# SQL data access

`drawen-sql` is Drawen's driver-neutral data layer, shaped after Qt's SQL
module. It provides the value model, prepared statements, cursors, error
reporting, schema inspection, transactions, and bounded result snapshots. The
core does **not** contain a SQL engine: a backend crate implements the driver
contract and the application chooses it explicitly. The workspace ships one
pure-Rust backend, `drawen-sql-gluesql`, for in-memory use.

The split follows the rest of the workspace. `paleo` defines the media
contract and backend crates decode codecs; `drawen-sql` defines the database
contract and a driver crate talks to an engine. The core workspace therefore
stays pure Rust and still needs no C toolchain.

```text
cargo add drawen-sql
```

## The pieces

| Type | Qt counterpart | Role |
| --- | --- | --- |
| `Value`, `DataType` | `QVariant`, QSql type hints | One SQL value and its storage class |
| `Field`, `Record` | `QSqlField`, `QSqlRecord` | Column metadata, a row, or a column set |
| `Index`, `SortOrder` | `QSqlIndex` | A primary or unique key with field order |
| `Error`, `ErrorKind` | `QSqlError` | Driver text, database text, and native code |
| `Driver` | `QSqlDriver` + plugin | Opens connections, reports capabilities |
| `Connection`, `Statement` | `QSqlResult` | Prepares statements, owns the cursor |
| `Database` | `QSqlDatabase` | One open connection |
| `Query` | `QSqlQuery` | A prepared statement with binding and iteration |
| `QueryModel` | `QSqlQueryModel` | An owned, bounded snapshot of a `SELECT` |

There is deliberately no `QSqlDatabase::addDatabase` registry. A `Driver` is a
value the application owns and passes to `Database::open`; tests substitute a
fake driver, and two independent data sources cannot collide on a process-wide
connection name.

## Opening a connection

```rust
use drawen_sql::{ConnectOptions, Database, Driver, Error};

fn open(driver: &dyn Driver, path: &str) -> Result<Database, Error> {
    Database::open(driver, &ConnectOptions::new(path))
}
```

`Driver::open` receives a `ConnectOptions` with the database name, optional
host, port, user, password, and driver-specific options. The driver reads what
it understands and returns an error for anything it cannot honor. `Database`
copies the driver name and `Features` when it opens, so the driver value itself
does not need to outlive the connection.

## The in-memory GlueSQL backend

`drawen-sql-gluesql` is the reference backend: a pure-Rust, synchronous engine
built on [GlueSQL](https://gluesql.org). It needs no C toolchain, which keeps
tests and small tools building everywhere the rest of the workspace does.

```rust
use drawen_sql::{ConnectOptions, Database, Error, Value};
use drawen_sql_gluesql::GlueDriver;

fn insert_person(id: i64, name: &str) -> Result<(), Error> {
    let mut database = Database::open(&GlueDriver::new(), &ConnectOptions::new(":memory:"))?;
    database.execute(
        "CREATE TABLE people (id INT PRIMARY KEY, name TEXT NOT NULL)",
        &[],
    )?;
    database.execute(
        "INSERT INTO people VALUES (?, ?)",
        &[Value::from(id), Value::from(name)],
    )?;
    Ok(())
}
```

Every connection owns a separate database, and it disappears when the
connection and its statements are dropped. `:memory:` is the only accepted
database name; a file path, a host, a user, or an unknown driver option is a
configuration error rather than silently ignored. `?` placeholders are rewritten
to GlueSQL's `$1`, `$2`, ... form; `$N` also passes through, but mixing the two
styles in one statement is rejected.

The backend advertises prepared queries, positional placeholders, and blobs. It
leaves transactions, named placeholders, and generated row ids unset because
GlueSQL's in-memory store does not implement them. Booleans read back as
integers `1`/`0`, and booleans in a `BOOLEAN` column must be written as SQL
literals (`TRUE`/`FALSE`) or with an explicit cast, since `drawen-sql` has no
boolean storage class to bind.

## Binding and reading

Binding is zero-based: index `0` is the first placeholder, matching
`Query::value(0)`. Named placeholders are used through `bind_value`:

```rust
use drawen_sql::{Database, Error, Value};

fn rename(database: &mut Database, id: i64, name: &str) -> Result<(), Error> {
    let mut query = database.prepare("UPDATE people SET name = :name WHERE id = :id")?;
    query
        .bind_value("name", name)?
        .bind_value("id", id)?
        .execute()?;
    Ok(())
}

fn names(database: &mut Database) -> Result<Vec<String>, Error> {
    let mut query = database.prepare("SELECT name FROM people ORDER BY name")?;
    query.execute()?;
    let mut names = Vec::new();
    while query.next()? {
        if let Some(name) = query.value_by_name("name").and_then(Value::as_str) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}
```

`Statement::record` describes the current row. Before the first `next`, a
`SELECT` reports its columns with `NULL` values, so the header can be built even
when the result set is empty.

Accessors are exact, not coercing. `Value::as_i64` returns `Some` only for
`Value::Integer`; `Value::as_str` only for `Value::Text`. A column that mixes
integers and reals, or stores numbers as text, is normalized by the code that
owns the schema, not silently by the shared value layer. Booleans are integers
(`0`/`1`) and `Value::as_bool` accepts any non-zero integer; dates and times are
strings until a driver or application maps them to its own calendar type.

## Table snapshots

`QueryModel` is the Drawen answer to `QSqlQueryModel`. It is plain owned data,
not a live cursor or an item-model subclass:

```rust
use drawen_sql::{Database, Error, QueryModel};

fn first_page(database: &mut Database) -> Result<Vec<Vec<String>>, Error> {
    let model = QueryModel::fetch(database, "SELECT id, name FROM people", 200)?;
    let _truncated = model.is_truncated();

    Ok(model
        .rows()
        .iter()
        .map(|row| row.values().map(ToString::to_string).collect())
        .collect())
}
```

`fetch` takes a row limit because an unbounded snapshot is the classic way to
freeze a UI. `is_truncated` reports that the limit was reached; the model does
not read past it, so the query cursor stays where the caller expects. Column
metadata is available through `columns()` and `column_names()`, which is what a
data-driven table needs for its header and cell types.

Feed the snapshot into a `VirtualTable` the same way as any other plain data:
the application owns the row list and writes it into the table's data source on
the UI thread. The SQL crate has no dependency on `drawen-ui` or
`drawen-widgets`.

## Threading

Connections and statements are `Send` but not `Sync`, and every call blocks.
Keep one connection on one worker and never query from `paint` or directly from
an input handler. The sanctioned shape is a task pool with a dispatcher:

```rust
use std::sync::{Arc, Mutex};

use drawen_sql::{Database, QueryModel};
use drawen_tasks::{TaskPool, UiDispatcher};

fn request_people(
    database: &Arc<Mutex<Database>>,
    pool: &TaskPool,
    dispatcher: &UiDispatcher<QueryModel>,
) {
    let shared = Arc::clone(database);
    let sender = dispatcher.sender();
    pool.spawn(move || {
        let mut database = shared.lock().expect("the connection lock is healthy");
        let model = QueryModel::fetch(&mut database, "SELECT id, name FROM people", 200)
            .expect("the query is valid");
        let _ = sender.send(model);
    });
}
```

On the UI thread, drain the delivered `QueryModel` values in `window_event` and
update application state. Workers own plain data; they never capture widgets,
signals, or subscriptions.

## Schema and transactions

```rust
let tables = database.tables()?;
let columns = database.schema("people")?;   // Record of names, types, flags
let key = database.primary_index("people")?; // Index with field order

database.begin_transaction()?;
// Prepare and execute statements with the same database handle.
if let Err(error) = database.commit() {
    database.rollback()?;
    return Err(error);
}
```

Transactions are explicit rather than an RAII guard. A guard that borrowed the
database would prevent preparing statements inside the transaction, and the
`begin`/`commit`/`rollback` shape is what SQL applications already use. Pair
`begin_transaction` with exactly one of `commit` or `rollback` on every path.

## Writing a driver

A driver crate implements three traits:

1. `Driver`: report a stable `name`, an honest `Features` set, and open a
   `Box<dyn Connection>` from `ConnectOptions`.
2. `Connection`: prepare statements, list tables, describe schema and primary
   keys, and map transaction calls to the engine.
3. `Statement`: bind zero-based positions and named parameters, execute,
   iterate, and return a `Record` for the current row. The statement owns its
   backend handle, so a `Query` stays usable after the database borrow ends.

Requirements that keep the contract predictable:

- `Statement::record` must return column metadata with `NULL` values before
  the first row of a `SELECT`.
- `bind` indices are zero-based. Report the engine's message through
  `Error::with_database_text` and its code through `Error::with_native_code`.
- Advertise only capabilities that work. If named binding is absent, leave
  `Features::NAMED_PLACEHOLDERS` unset and let the default
  `Statement::bind_value` return `ErrorKind::Unsupported`.
- Return owned values from the engine; do not leak engine handles through the
  public types.

`drawen-sql-gluesql` is the reference implementation of this contract, and
`crates/drawen-sql/tests/query.rs` still exercises the traits with an in-file
fake driver. A new engine stays a separate crate; the core never learns its
name.

## Current limits

- The core has no engine or SQL parser. It carries statements to an engine and
  results back.
- `drawen-sql-gluesql` is in-memory only: there is no file-backed storage, no
  transactions, no named placeholders, and no generated row ids. Create the
  schema on every fresh connection.
- No async API, connection pooling, notifications, batch execution, or multiple
  result sets. Blocking calls are the contract.
- No RAII transaction guard; transactions are explicit calls.
- BLOBs are `Vec<u8>`. Dates, times, and decimals are text or the primitive the
  driver maps them to; there is no calendar or decimal dependency.
- `Value` equality follows `f64` semantics, so `NaN` is not equal to itself.
