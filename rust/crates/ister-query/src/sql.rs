//! The values of a statement that is put together at run time, kept next to its text so that
//! one definition can be run more than once (a count and then a page).

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::Arguments;
use sqlx::postgres::PgArguments;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Text(String),
    Long(i64),
    Double(f64),
    Instant(DateTime<Utc>),
    Local(NaiveDateTime),
    Uuid(Uuid),
    Uuids(Vec<Uuid>),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Binds {
    values: Vec<Value>,
}

impl Binds {
    /// Keeps the value and gives the placeholder that stands for it in the statement.
    pub(crate) fn add(&mut self, value: Value) -> String {
        self.values.push(value);
        format!("${}", self.values.len())
    }

    pub(crate) fn arguments(&self) -> sqlx::Result<PgArguments> {
        let mut arguments = PgArguments::default();
        for value in &self.values {
            match value {
                Value::Text(text) => arguments.add(text.clone()),
                Value::Long(number) => arguments.add(*number),
                Value::Double(number) => arguments.add(*number),
                Value::Instant(instant) => arguments.add(*instant),
                Value::Local(local) => arguments.add(*local),
                Value::Uuid(id) => arguments.add(*id),
                Value::Uuids(ids) => arguments.add(ids.clone()),
            }
            .map_err(sqlx::Error::Encode)?;
        }
        Ok(arguments)
    }
}
