//! Driver-neutral SQL values, records, queries, and table snapshots for Drawen.
//!
//! The crate follows the shape of Qt's SQL module: an application opens a
//! database through a driver, prepares a query, binds plain [`Value`]s, and
//! reads [`Record`]s. Unlike Qt, there is no global connection registry and no
//! driver plugin loading. A driver is an ordinary Rust value that the
//! application constructs and passes in, so tests can substitute one and a
//! long-lived application never depends on hidden process-wide state.
//!
//! The crate itself is pure Rust and has no dependencies. It defines the
//! contract, the value model, and the query surface; a concrete backend lives
//! in a separate crate that implements the driver contract. That split keeps
//! the core workspace free of a C toolchain and lets the application choose
//! exactly one engine.
//!
//! # Example
//!
//! ```
//! use drawen_sql::{DataType, Field, Record, Value};
//!
//! let mut row = Record::new();
//! row.append(Field::with_value("name", DataType::Text, "Ada"));
//! row.append(Field::with_value("born", DataType::Integer, 1815_i32));
//!
//! assert_eq!(row.value_by_name("NAME"), Some(&Value::Text("Ada".into())));
//! assert_eq!(row.value_by_name("born").and_then(Value::as_i64), Some(1815));
//! ```
//!
//! # Threading
//!
//! Every type in this crate is plain owned data. Connections and statements
//! are `Send` but not `Sync`: one connection belongs to one thread at a time.
//! Queries block, so a native Drawen application runs them on a
//! [`drawen-tasks`](https://docs.rs/drawen-tasks) worker and delivers the
//! resulting [`Record`]s or a query snapshot to the UI thread. Never hand a
//! widget or a signal to a worker; the SQL layer never touches either.

mod error;
mod field;
mod index;
mod record;
mod value;

pub use error::{Error, ErrorKind, Result};
pub use field::Field;
pub use index::{Index, SortOrder};
pub use record::Record;
pub use value::{DataType, Value};
