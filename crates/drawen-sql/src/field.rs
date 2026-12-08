use crate::{DataType, Value};

/// One column of a record: its name, declared type, flags, and current value.
///
/// A field doubles as column metadata and as a cell. Drivers build an empty
/// record by appending fields with [`Field::new`]; a query fills the values in
/// as it walks rows. The `required`, `readonly`, and `generated` flags are
/// hints from the engine, used by form and table editors to decide what may be
/// written back.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    name: String,
    data_type: DataType,
    value: Value,
    required: bool,
    readonly: bool,
    generated: bool,
}

impl Field {
    /// Creates a field with a name, a declared type, and a `NULL` value.
    #[must_use]
    pub fn new(name: impl Into<String>, data_type: DataType) -> Self {
        Self {
            name: name.into(),
            data_type,
            value: Value::Null,
            required: false,
            readonly: false,
            generated: false,
        }
    }

    /// Creates a field that already holds a value.
    #[must_use]
    pub fn with_value(
        name: impl Into<String>,
        data_type: DataType,
        value: impl Into<Value>,
    ) -> Self {
        let mut field = Self::new(name, data_type);
        field.value = value.into();
        field
    }

    /// Returns the field name as the engine reported it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Renames the field.
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    /// Returns the declared type or the affinity inferred by the driver.
    #[must_use]
    pub fn data_type(&self) -> DataType {
        self.data_type
    }

    /// Replaces the declared type.
    pub fn set_data_type(&mut self, data_type: DataType) {
        self.data_type = data_type;
    }

    /// Returns the current value.
    #[must_use]
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Replaces the current value.
    pub fn set_value(&mut self, value: impl Into<Value>) {
        self.value = value.into();
    }

    /// Resets the value to `NULL` and keeps the metadata.
    pub fn clear(&mut self) {
        self.value = Value::Null;
    }

    /// Returns whether the current value is `NULL`.
    #[must_use]
    pub fn is_null(&self) -> bool {
        self.value.is_null()
    }

    /// Returns whether the engine reports the column as `NOT NULL`.
    #[must_use]
    pub fn is_required(&self) -> bool {
        self.required
    }

    /// Marks the column as `NOT NULL`.
    pub fn set_required(&mut self, required: bool) {
        self.required = required;
    }

    /// Returns whether the engine reports the column as read-only.
    #[must_use]
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Marks the column as read-only.
    pub fn set_readonly(&mut self, readonly: bool) {
        self.readonly = readonly;
    }

    /// Returns whether the engine computes the column itself.
    #[must_use]
    pub fn is_generated(&self) -> bool {
        self.generated
    }

    /// Marks the column as engine-generated, such as an auto-increment key.
    pub fn set_generated(&mut self, generated: bool) {
        self.generated = generated;
    }

    /// Takes the value out of the field, leaving the field without it.
    #[must_use]
    pub fn into_value(self) -> Value {
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_carries_metadata_and_a_value() {
        let mut field = Field::with_value("name", DataType::Text, "Ada");
        assert_eq!(field.name(), "name");
        assert_eq!(field.data_type(), DataType::Text);
        assert_eq!(field.value(), &Value::Text(String::from("Ada")));
        assert!(!field.is_null());

        field.set_required(true);
        field.set_readonly(true);
        field.set_generated(true);
        field.clear();
        assert!(field.is_null());
        assert!(field.is_required());
        assert!(field.is_readonly());
        assert!(field.is_generated());
    }

    #[test]
    fn renaming_keeps_the_value() {
        let mut field = Field::with_value("old", DataType::Integer, 3_i32);
        field.set_name("new");
        assert_eq!(field.name(), "new");
        assert_eq!(field.into_value(), Value::Integer(3));
    }
}
