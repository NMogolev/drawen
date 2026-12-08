use std::iter::FromIterator;

use crate::{DataType, Field, Value};

/// An ordered set of named [`Field`]s, with values when it describes a row.
///
/// A record is both the schema of a result set and one row of it: drivers
/// append fields with only metadata before a query runs, then fill in values
/// for each row. Lookups by name are ASCII-case-insensitive, matching how SQL
/// engines report identifiers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    fields: Vec<Field>,
}

impl Record {
    /// Creates an empty record.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty record with room for `capacity` fields.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            fields: Vec::with_capacity(capacity),
        }
    }

    /// Appends a field and returns its position.
    pub fn append(&mut self, field: Field) -> usize {
        self.fields.push(field);
        self.fields.len() - 1
    }

    /// Inserts a field at `index`, or appends it when `index` is out of bounds.
    pub fn insert(&mut self, index: usize, field: Field) {
        let index = index.min(self.fields.len());
        self.fields.insert(index, field);
    }

    /// Removes and returns the field at `index`.
    pub fn remove(&mut self, index: usize) -> Option<Field> {
        (index < self.fields.len()).then(|| self.fields.remove(index))
    }

    /// Removes every field.
    pub fn clear(&mut self) {
        self.fields.clear();
    }

    /// Returns the number of fields.
    #[must_use]
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Returns whether the record has no fields.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Returns the position of the field called `name`, ignoring ASCII case.
    #[must_use]
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.fields
            .iter()
            .position(|field| field.name().eq_ignore_ascii_case(name))
    }

    /// Returns whether the record has a field called `name`.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.index_of(name).is_some()
    }

    /// Returns the field at `index`.
    #[must_use]
    pub fn field(&self, index: usize) -> Option<&Field> {
        self.fields.get(index)
    }

    /// Returns the mutable field at `index`.
    pub fn field_mut(&mut self, index: usize) -> Option<&mut Field> {
        self.fields.get_mut(index)
    }

    /// Returns the field called `name`, ignoring ASCII case.
    #[must_use]
    pub fn field_by_name(&self, name: &str) -> Option<&Field> {
        self.index_of(name).and_then(|index| self.field(index))
    }

    /// Returns the mutable field called `name`, ignoring ASCII case.
    pub fn field_by_name_mut(&mut self, name: &str) -> Option<&mut Field> {
        self.index_of(name).and_then(|index| self.field_mut(index))
    }

    /// Returns the value at `index`.
    #[must_use]
    pub fn value(&self, index: usize) -> Option<&Value> {
        self.field(index).map(Field::value)
    }

    /// Returns the value of the field called `name`, ignoring ASCII case.
    #[must_use]
    pub fn value_by_name(&self, name: &str) -> Option<&Value> {
        self.field_by_name(name).map(Field::value)
    }

    /// Replaces the value at `index` and reports whether the field exists.
    pub fn set_value(&mut self, index: usize, value: impl Into<Value>) -> bool {
        let Some(field) = self.field_mut(index) else {
            return false;
        };
        field.set_value(value);
        true
    }

    /// Replaces the value of the field called `name`, ignoring ASCII case, and
    /// reports whether the field exists.
    pub fn set_value_by_name(&mut self, name: &str, value: impl Into<Value>) -> bool {
        let Some(field) = self.field_by_name_mut(name) else {
            return false;
        };
        field.set_value(value);
        true
    }

    /// Returns whether the value at `index` is `NULL`.
    #[must_use]
    pub fn is_null(&self, index: usize) -> Option<bool> {
        self.field(index).map(Field::is_null)
    }

    /// Returns the field values in order.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Value> + '_ {
        self.fields.iter().map(Field::value)
    }

    /// Returns the fields in order.
    pub fn iter(&self) -> std::slice::Iter<'_, Field> {
        self.fields.iter()
    }

    /// Returns the fields in order.
    pub fn fields(&self) -> std::slice::Iter<'_, Field> {
        self.iter()
    }

    /// Returns the field names in order.
    pub fn field_names(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.fields.iter().map(Field::name)
    }

    /// Returns a record with the same field metadata and no values.
    ///
    /// This is how a result set describes its columns before the first row is
    /// read.
    #[must_use]
    pub fn schema_only(&self) -> Self {
        let fields = self
            .fields
            .iter()
            .cloned()
            .map(|mut field| {
                field.clear();
                field
            })
            .collect();
        Self { fields }
    }

    /// Takes the fields out of the record.
    #[must_use]
    pub fn into_fields(self) -> Vec<Field> {
        self.fields
    }

    /// Builds a record of `NULL` fields from `(name, type)` pairs.
    ///
    /// This is a convenience for drivers that know a table's columns but not
    /// any row yet.
    #[must_use]
    pub fn from_columns<I, N>(columns: I) -> Self
    where
        I: IntoIterator<Item = (N, DataType)>,
        N: Into<String>,
    {
        columns
            .into_iter()
            .map(|(name, data_type)| Field::new(name, data_type))
            .collect()
    }
}

impl FromIterator<Field> for Record {
    fn from_iter<T: IntoIterator<Item = Field>>(iter: T) -> Self {
        Self {
            fields: Vec::from_iter(iter),
        }
    }
}

impl IntoIterator for Record {
    type Item = Field;
    type IntoIter = std::vec::IntoIter<Field>;

    fn into_iter(self) -> Self::IntoIter {
        self.fields.into_iter()
    }
}

impl<'record> IntoIterator for &'record Record {
    type Item = &'record Field;
    type IntoIter = std::slice::Iter<'record, Field>;

    fn into_iter(self) -> Self::IntoIter {
        self.fields.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> Record {
        Record::from_columns([
            ("id", DataType::Integer),
            ("Name", DataType::Text),
            ("active", DataType::Bool),
        ])
    }

    #[test]
    fn lookup_by_name_ignores_ascii_case() {
        let mut record = person();
        assert_eq!(record.index_of("name"), Some(1));
        assert_eq!(record.index_of("NAME"), Some(1));
        assert_eq!(record.index_of("missing"), None);
        assert!(record.contains("ACTIVE"));

        assert!(record.set_value_by_name("name", "Ada"));
        assert_eq!(
            record.value_by_name("Name"),
            Some(&Value::Text(String::from("Ada")))
        );
        assert!(!record.set_value_by_name("missing", 1_i32));
    }

    #[test]
    fn values_follow_field_order() {
        let mut record = person();
        assert!(record.set_value(0, 1_i32));
        assert!(record.set_value(1, "Ada"));
        let values: Vec<_> = record.values().cloned().collect();
        assert_eq!(
            values,
            vec![
                Value::Integer(1),
                Value::Text(String::from("Ada")),
                Value::Null
            ]
        );
        assert_eq!(record.is_null(2), Some(true));
        assert_eq!(record.is_null(9), None);
    }

    #[test]
    fn insert_and_remove_adjust_positions() {
        let mut record = person();
        record.insert(1, Field::new("middle", DataType::Text));
        assert_eq!(record.index_of("middle"), Some(1));
        assert_eq!(record.len(), 4);

        record.insert(99, Field::new("last", DataType::Text));
        assert_eq!(record.field(4).map(Field::name), Some("last"));

        let removed = record.remove(0).expect("the first field exists");
        assert_eq!(removed.name(), "id");
        assert_eq!(record.len(), 4);
        assert!(record.remove(99).is_none());
    }

    #[test]
    fn schema_only_clears_values_and_keeps_metadata() {
        let mut record = person();
        assert!(record.set_value(1, "Ada"));
        let schema = record.schema_only();
        assert_eq!(schema.len(), 3);
        assert_eq!(
            schema.field_names().collect::<Vec<_>>(),
            ["id", "Name", "active"]
        );
        assert!(schema.values().all(Value::is_null));
        assert!(!record.field(1).expect("field exists").is_null());
    }

    #[test]
    fn records_iterate_by_value_and_reference() {
        let record = person();
        assert_eq!((&record).into_iter().count(), 3);
        assert_eq!(record.clone().into_iter().count(), 3);
    }
}
