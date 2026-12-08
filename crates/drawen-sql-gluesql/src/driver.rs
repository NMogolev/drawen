use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use drawen_sql::{
    ConnectOptions, Connection, DataType, Driver, Error, Features, Field, Index, Record, Result,
    SortOrder, Statement, Value,
};
use gluesql::core::{
    ast::{DataType as GlueDataType, ToSql},
    data::{Schema, Value as GlueValue},
    executor::{Payload, PayloadVariable},
    prelude::{Glue, parse},
    sqlparser::ast::Statement as SqlStatement,
    store::Store,
    translate::{IntoParamLiteral, ParamLiteral},
};
use gluesql::gluesql_memory_storage::MemoryStorage;

use crate::placeholders;

/// The [`GlueSQL`](https://gluesql.org) backend for [`drawen_sql`].
///
/// Every connection owns one independent, in-memory `GlueSQL` database. The only
/// accepted database name is `:memory:`; host, port, user, password, and
/// driver-specific options are rejected rather than ignored.
///
/// The backend supports prepared statements, positional placeholders, and
/// blobs. It does not support named placeholders, generated row ids, or
/// transactions: `GlueSQL`'s in-memory store does not implement them, so the
/// corresponding [`Features`] flags are left unset instead of failing at
/// runtime.
///
/// # Example
///
/// ```
/// use drawen_sql::{ConnectOptions, Database, Value};
/// use drawen_sql_gluesql::GlueDriver;
///
/// let mut database =
///     Database::open(&GlueDriver::new(), &ConnectOptions::new(":memory:"))?;
/// database.execute(
///     "CREATE TABLE people (id INT PRIMARY KEY, name TEXT NOT NULL)",
///     &[],
/// )?;
/// database.execute(
///     "INSERT INTO people VALUES (?, ?)",
///     &[Value::from(1_i64), Value::from("Ada")],
/// )?;
/// # Ok::<(), drawen_sql::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct GlueDriver;

impl GlueDriver {
    /// Creates the in-memory `GlueSQL` driver.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Driver for GlueDriver {
    fn name(&self) -> &'static str {
        "gluesql-memory"
    }

    fn features(&self) -> Features {
        Features::PREPARED_QUERIES | Features::POSITIONAL_PLACEHOLDERS | Features::BLOBS
    }

    fn open(&self, options: &ConnectOptions) -> Result<Box<dyn Connection>> {
        let database = options.database();
        if !database.is_empty() && database != ":memory:" {
            return Err(Error::configuration(format!(
                "the GlueSQL memory backend only accepts `:memory:` as its database name, not `{database}`"
            )));
        }
        if options.host().is_some()
            || options.port().is_some()
            || options.user().is_some()
            || options.password().is_some()
        {
            return Err(Error::configuration(
                "the GlueSQL memory backend does not use host, port, user, or password options",
            ));
        }

        let extra: Vec<&str> = options.options().map(|(key, _)| key).collect();
        if !extra.is_empty() {
            return Err(Error::configuration(format!(
                "the GlueSQL memory backend does not understand the driver options: {}",
                extra.join(", ")
            )));
        }

        Ok(Box::new(GlueConnection::new()))
    }
}

struct GlueConnection {
    engine: Option<Arc<Mutex<Glue<MemoryStorage>>>>,
}

impl GlueConnection {
    fn new() -> Self {
        Self {
            engine: Some(Arc::new(Mutex::new(Glue::new(MemoryStorage::default())))),
        }
    }

    fn engine(&self) -> Result<&Arc<Mutex<Glue<MemoryStorage>>>> {
        self.engine
            .as_ref()
            .ok_or_else(|| Error::connection("the GlueSQL connection is closed"))
    }
}

fn lock(engine: &Arc<Mutex<Glue<MemoryStorage>>>) -> MutexGuard<'_, Glue<MemoryStorage>> {
    engine.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Connection for GlueConnection {
    fn is_open(&self) -> bool {
        self.engine.is_some()
    }

    fn close(&mut self) {
        self.engine = None;
    }

    fn prepare(&mut self, sql: &str) -> Result<Box<dyn Statement>> {
        let engine = Arc::clone(self.engine()?);
        let (sql, parameter_count) = placeholders::rewrite(sql)?;
        let statements = parse(&sql).map_err(|error| {
            Error::statement("cannot parse statement").with_database_text(error.to_string())
        })?;

        let statement = match statements.as_slice() {
            [statement] => statement,
            [] => return Err(Error::statement("the statement is empty")),
            _ => {
                return Err(Error::statement(
                    "the GlueSQL backend executes exactly one statement per query",
                ));
            }
        };

        Ok(Box::new(GlueStatement::new(
            engine,
            sql,
            parameter_count,
            is_row_statement(statement),
        )))
    }

    fn tables(&mut self) -> Result<Vec<String>> {
        let engine = self.engine()?;
        let engine = lock(engine);
        let schemas = engine.storage.fetch_all_schemas().map_err(|error| {
            Error::statement("cannot list tables").with_database_text(error.to_string())
        })?;
        Ok(schemas
            .into_iter()
            .map(|schema| schema.table_name)
            .collect())
    }

    fn schema(&mut self, table: &str) -> Result<Record> {
        let engine = self.engine()?;
        let engine = lock(engine);
        let schema = engine
            .storage
            .fetch_schema(table)
            .map_err(|error| {
                Error::statement("cannot read the table schema")
                    .with_database_text(error.to_string())
            })?
            .ok_or_else(|| table_missing(table))?;
        Ok(record_from_schema(&schema))
    }

    fn primary_index(&mut self, table: &str) -> Result<Index> {
        let engine = self.engine()?;
        let engine = lock(engine);
        let schema = engine
            .storage
            .fetch_schema(table)
            .map_err(|error| {
                Error::statement("cannot read the table schema")
                    .with_database_text(error.to_string())
            })?
            .ok_or_else(|| table_missing(table))?;

        let mut index = Index::new("");
        let mut unique = false;
        if let Some(columns) = schema.column_defs {
            for column in columns {
                if column.unique.is_some_and(|option| option.is_primary) {
                    index.append(
                        Field::new(column.name, data_type(&column.data_type)),
                        SortOrder::Ascending,
                    );
                    unique = true;
                }
            }
        }
        index.set_unique(unique);
        Ok(index)
    }
}

fn table_missing(table: &str) -> Error {
    Error::statement(format!("table `{table}` does not exist"))
}

fn is_row_statement(statement: &SqlStatement) -> bool {
    matches!(
        statement,
        SqlStatement::Query(_)
            | SqlStatement::ShowTables { .. }
            | SqlStatement::ShowFunctions { .. }
            | SqlStatement::ShowVariable { .. }
            | SqlStatement::ShowColumns { .. }
    )
}

fn record_from_schema(schema: &Schema) -> Record {
    let mut record = Record::new();
    if let Some(columns) = &schema.column_defs {
        for column in columns {
            let mut field = Field::new(column.name.clone(), data_type(&column.data_type));
            field.set_required(!column.nullable);
            record.append(field);
        }
    }
    record
}

fn data_type(value: &GlueDataType) -> DataType {
    match value {
        GlueDataType::Boolean => DataType::Bool,
        GlueDataType::Int8
        | GlueDataType::Int16
        | GlueDataType::Int32
        | GlueDataType::Int
        | GlueDataType::Int128
        | GlueDataType::Uint8
        | GlueDataType::Uint16
        | GlueDataType::Uint32
        | GlueDataType::Uint64
        | GlueDataType::Uint128 => DataType::Integer,
        GlueDataType::Float32 | GlueDataType::Float => DataType::Real,
        GlueDataType::Text
        | GlueDataType::Decimal
        | GlueDataType::Interval
        | GlueDataType::Uuid
        | GlueDataType::Map
        | GlueDataType::List
        | GlueDataType::Point
        | GlueDataType::Inet => DataType::Text,
        GlueDataType::Bytea => DataType::Blob,
        GlueDataType::Date => DataType::Date,
        GlueDataType::Timestamp => DataType::DateTime,
        GlueDataType::Time => DataType::Time,
    }
}

fn to_value(value: &GlueValue) -> Value {
    match value {
        GlueValue::Null => Value::Null,
        GlueValue::Bool(boolean) => Value::Integer(i64::from(*boolean)),
        GlueValue::I8(number) => Value::Integer(i64::from(*number)),
        GlueValue::I16(number) => Value::Integer(i64::from(*number)),
        GlueValue::I32(number) => Value::Integer(i64::from(*number)),
        GlueValue::I64(number) => Value::Integer(*number),
        GlueValue::I128(number) => integer(*number),
        GlueValue::U8(number) => Value::Integer(i64::from(*number)),
        GlueValue::U16(number) => Value::Integer(i64::from(*number)),
        GlueValue::U32(number) => Value::Integer(i64::from(*number)),
        GlueValue::U64(number) => unsigned(*number),
        GlueValue::U128(number) => unsigned_wide(*number),
        GlueValue::F32(number) => Value::Real(f64::from(*number)),
        GlueValue::F64(number) => Value::Real(*number),
        GlueValue::Decimal(number) => Value::Text(number.to_string()),
        GlueValue::Str(text) => Value::Text(text.clone()),
        GlueValue::Bytea(bytes) => Value::Blob(bytes.clone()),
        GlueValue::Uuid(number) => Value::Text(uuid_text(*number)),
        GlueValue::Date(date) => Value::Text(date.to_string()),
        GlueValue::Timestamp(timestamp) => Value::Text(timestamp.to_string()),
        GlueValue::Time(time) => Value::Text(time.to_string()),
        GlueValue::Interval(interval) => Value::Text(interval.to_sql_str()),
        GlueValue::Inet(address) => Value::Text(address.to_string()),
        GlueValue::Map(_) | GlueValue::List(_) | GlueValue::Point(_) => Value::Text(value.to_sql()),
    }
}

fn integer(value: i128) -> Value {
    i64::try_from(value).map_or_else(|_| Value::Text(value.to_string()), Value::Integer)
}

fn unsigned(value: u64) -> Value {
    i64::try_from(value).map_or_else(|_| Value::Text(value.to_string()), Value::Integer)
}

fn unsigned_wide(value: u128) -> Value {
    i64::try_from(value).map_or_else(|_| Value::Text(value.to_string()), Value::Integer)
}

fn uuid_text(value: u128) -> String {
    use std::fmt::Write as _;

    let bytes = value.to_be_bytes();
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[derive(Clone, Debug)]
enum GlueParam {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<Value> for GlueParam {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Integer(number) => Self::Integer(number),
            Value::Real(number) => Self::Real(number),
            Value::Text(text) => Self::Text(text),
            Value::Blob(bytes) => Self::Blob(bytes),
        }
    }
}

impl IntoParamLiteral for GlueParam {
    fn into_param_literal(self) -> ParamLiteral {
        match self {
            Self::Null => ParamLiteral::null(),
            Self::Integer(number) => number.into_param_literal(),
            Self::Real(number) => number.into_param_literal(),
            Self::Text(text) => text.into_param_literal(),
            Self::Blob(bytes) => bytes.into_param_literal(),
        }
    }
}

struct GlueStatement {
    engine: Arc<Mutex<Glue<MemoryStorage>>>,
    sql: String,
    parameter_count: usize,
    is_select: bool,
    parameters: Vec<Option<GlueParam>>,
    rows: Vec<Vec<Value>>,
    header: Record,
    record: Record,
    cursor: usize,
    executed: bool,
    affected_rows: u64,
}

impl GlueStatement {
    fn new(
        engine: Arc<Mutex<Glue<MemoryStorage>>>,
        sql: String,
        parameter_count: usize,
        is_select: bool,
    ) -> Self {
        Self {
            engine,
            sql,
            parameter_count,
            is_select,
            parameters: vec![None; parameter_count],
            rows: Vec::new(),
            header: Record::new(),
            record: Record::new(),
            cursor: 0,
            executed: false,
            affected_rows: 0,
        }
    }

    fn set_result(&mut self, labels: &[String], rows: Vec<Vec<Value>>) {
        let header = Record::from_columns(labels.iter().enumerate().map(|(index, label)| {
            let data_type = rows
                .first()
                .and_then(|row| row.get(index))
                .map_or(DataType::Null, Value::data_type);
            (label.clone(), data_type)
        }));
        self.rows = rows;
        self.header = header;
        self.record = self.header.clone();
        self.cursor = 0;
    }

    fn set_variable(&mut self, variable: PayloadVariable) {
        match variable {
            PayloadVariable::Tables(tables) => self.set_values("table", tables),
            PayloadVariable::Functions(functions) => self.set_values("function", functions),
            PayloadVariable::Version(version) => {
                self.set_result(&["version".to_owned()], vec![vec![Value::Text(version)]]);
            }
        }
    }

    fn set_values(&mut self, label: &str, values: Vec<String>) {
        let rows = values
            .into_iter()
            .map(|value| vec![Value::Text(value)])
            .collect();
        self.set_result(&[label.to_owned()], rows);
    }
}

impl Statement for GlueStatement {
    fn parameter_count(&self) -> usize {
        self.parameter_count
    }

    fn bind(&mut self, index: usize, value: Value) -> Result<()> {
        let Some(parameter) = self.parameters.get_mut(index) else {
            return Err(Error::statement(format!(
                "parameter index {index} is out of range; the statement has {} parameter(s)",
                self.parameter_count
            )));
        };
        *parameter = Some(GlueParam::from(value));
        Ok(())
    }

    fn execute(&mut self) -> Result<()> {
        let mut parameters = Vec::with_capacity(self.parameters.len());
        for (index, parameter) in self.parameters.iter().enumerate() {
            let Some(parameter) = parameter else {
                return Err(Error::statement(format!("parameter {index} is not bound")));
            };
            parameters.push(parameter.clone());
        }

        let payload = {
            let mut engine = lock(&self.engine);
            let mut payloads =
                engine
                    .execute_with_params(&self.sql, parameters)
                    .map_err(|error| {
                        Error::statement("cannot execute statement")
                            .with_database_text(error.to_string())
                    })?;
            payloads
                .pop()
                .ok_or_else(|| Error::statement("the statement produced no result"))?
        };

        self.executed = true;
        self.affected_rows = 0;
        match payload {
            Payload::Select { labels, rows } => {
                let rows = rows
                    .into_iter()
                    .map(|row| row.iter().map(to_value).collect())
                    .collect();
                self.set_result(&labels, rows);
            }
            Payload::SelectMap(rows) => {
                let labels = rows
                    .first()
                    .map(|row| row.keys().cloned().collect::<Vec<_>>())
                    .unwrap_or_default();
                let rows = rows
                    .into_iter()
                    .map(|row| {
                        labels
                            .iter()
                            .map(|label| row.get(label).map_or(Value::Null, to_value))
                            .collect()
                    })
                    .collect();
                self.set_result(&labels, rows);
            }
            Payload::ShowColumns(columns) => {
                let rows = columns
                    .into_iter()
                    .map(|(name, data_type)| {
                        vec![Value::Text(name), Value::Text(data_type.to_string())]
                    })
                    .collect();
                self.set_result(&["name".to_owned(), "type".to_owned()], rows);
            }
            Payload::ShowVariable(variable) => self.set_variable(variable),
            Payload::Insert(count)
            | Payload::Update(count)
            | Payload::Delete(count)
            | Payload::DropTable(count) => {
                self.set_result(&[], Vec::new());
                self.affected_rows = u64::try_from(count).unwrap_or(u64::MAX);
            }
            Payload::Create
            | Payload::DropFunction
            | Payload::AlterTable
            | Payload::CreateIndex
            | Payload::DropIndex
            | Payload::StartTransaction
            | Payload::Commit
            | Payload::Rollback => {
                self.set_result(&[], Vec::new());
            }
        }
        Ok(())
    }

    fn is_active(&self) -> bool {
        self.executed
    }

    fn is_select(&self) -> bool {
        self.is_select
    }

    fn next(&mut self) -> Result<bool> {
        if !self.executed {
            return Err(Error::statement("statement has not been executed"));
        }
        if !self.is_select || self.cursor >= self.rows.len() {
            self.record = self.header.clone();
            return Ok(false);
        }

        let row = &self.rows[self.cursor];
        self.record = self.header.clone();
        for (index, value) in row.iter().enumerate() {
            if let Some(field) = self.record.field_mut(index) {
                field.set_value(value.clone());
            }
        }
        self.cursor += 1;
        Ok(true)
    }

    fn record(&self) -> &Record {
        &self.record
    }

    fn affected_rows(&self) -> u64 {
        self.affected_rows
    }
}
