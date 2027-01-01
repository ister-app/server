//! Decimals leave as JSON numbers: that is what a client of the API reads them as.

use serde::Serializer;
use sqlx::types::BigDecimal;

fn as_f64(value: &BigDecimal) -> f64 {
    value.to_string().parse().unwrap_or(f64::NAN)
}

pub fn required<S: Serializer>(value: &BigDecimal, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_f64(as_f64(value))
}

pub fn optional<S: Serializer>(value: &Option<BigDecimal>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.serialize_some(&as_f64(value)),
        None => serializer.serialize_none(),
    }
}
