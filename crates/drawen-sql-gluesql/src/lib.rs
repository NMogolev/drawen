//! An in-memory `GlueSQL` backend for [`drawen_sql`].
//!
//! This crate keeps [`drawen-sql`](drawen_sql) driver-neutral: the core defines
//! the contract, and this crate supplies one pure-Rust engine. It is a
//! reference backend, not a general database: every connection owns a separate
//! in-memory `GlueSQL` database, and `:memory:` is the only accepted database
//! name.

mod driver;
mod placeholders;

pub use driver::GlueDriver;
