use crate::{Field, Record};

/// The order of the fields in an [`Index`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum SortOrder {
    /// Smaller values sort first.
    #[default]
    Ascending,
    /// Larger values sort first.
    Descending,
}

impl SortOrder {
    /// Returns whether the order is [`SortOrder::Descending`].
    #[must_use]
    pub fn is_descending(self) -> bool {
        matches!(self, Self::Descending)
    }
}

/// A named key: a primary key, a unique key, or an engine-reported index.
///
/// The field list uses the same [`Record`] container as a row so a key can be
/// rendered by the same table code as result data. A driver may leave the
/// field values empty; only names, types, and order are required.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    name: String,
    fields: Record,
    orders: Vec<SortOrder>,
    unique: bool,
}

impl Index {
    /// Creates an empty index with a name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            fields: Record::new(),
            orders: Vec::new(),
            unique: false,
        }
    }

    /// Returns the index name, which the engine may leave empty for an
    /// unnamed primary key.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Renames the index.
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    /// Appends a key field with its sort order.
    pub fn append(&mut self, field: Field, order: SortOrder) {
        self.fields.append(field);
        self.orders.push(order);
    }

    /// Removes every key field.
    pub fn clear(&mut self) {
        self.fields.clear();
        self.orders.clear();
    }

    /// Returns the number of key fields.
    #[must_use]
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Returns whether the index has no key fields.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Returns the key field at `index`.
    #[must_use]
    pub fn field(&self, index: usize) -> Option<&Field> {
        self.fields.field(index)
    }

    /// Returns the sort order of the key field at `index`.
    ///
    /// An out-of-range index reports [`SortOrder::Ascending`], the SQL
    /// default, so callers can render an index without checking bounds.
    #[must_use]
    pub fn order(&self, index: usize) -> SortOrder {
        self.orders.get(index).copied().unwrap_or_default()
    }

    /// Returns whether the engine reports the key as unique.
    #[must_use]
    pub fn is_unique(&self) -> bool {
        self.unique
    }

    /// Records whether the key is unique.
    pub fn set_unique(&mut self, unique: bool) {
        self.unique = unique;
    }

    /// Returns the key fields.
    #[must_use]
    pub fn fields(&self) -> &Record {
        &self.fields
    }

    /// Returns the key field names in order.
    pub fn field_names(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.fields.field_names()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DataType;

    #[test]
    fn an_index_keeps_field_order_and_direction() {
        let mut index = Index::new("people_pkey");
        index.set_unique(true);
        index.append(
            Field::new("last_name", DataType::Text),
            SortOrder::Ascending,
        );
        index.append(Field::new("id", DataType::Integer), SortOrder::Descending);

        assert_eq!(index.len(), 2);
        assert!(!index.is_empty());
        assert_eq!(index.name(), "people_pkey");
        assert!(index.is_unique());
        assert_eq!(index.field_names().collect::<Vec<_>>(), ["last_name", "id"]);
        assert!(!index.order(0).is_descending());
        assert!(index.order(1).is_descending());
        assert_eq!(index.order(9), SortOrder::Ascending);
        assert!(index.field(9).is_none());
    }
}
