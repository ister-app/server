//! The `sourceUri` recorded on derived rows (metadata, images): `file://path` or the `s3://`
//! uri itself.

use crate::object_store::ObjectRef;

pub fn of(path: &str) -> String {
    if ObjectRef::is_s3_uri(path) { path.to_string() } else { format!("file://{path}") }
}
