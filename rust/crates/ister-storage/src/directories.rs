//! What a directory row says about its storage, and the queries that find directories.

use ister_db::PgPool;
use ister_db::rows::{Directory, Library, Node};
use uuid::Uuid;

use crate::Result;

pub const STORAGE_LOCAL: &str = "LOCAL";
pub const STORAGE_S3: &str = "S3";
pub const TYPE_LIBRARY: &str = "LIBRARY";
pub const TYPE_CACHE: &str = "CACHE";

pub fn is_s3(directory: &Directory) -> bool {
    directory.storage_kind == STORAGE_S3
}

fn prefixed(alias: &str, columns: &str) -> String {
    columns.split(", ").map(|column| format!("{alias}.{column}")).collect::<Vec<_>>().join(", ")
}

pub async fn find_by_id(pool: &PgPool, id: Uuid) -> Result<Option<Directory>> {
    let query = format!("select {} from {} where id = $1", Directory::COLUMNS, Directory::TABLE);
    Ok(sqlx::query_as(ister_db::sql(query)).bind(id).fetch_optional(pool).await?)
}

pub async fn find_by_name(pool: &PgPool, name: &str) -> Result<Option<Directory>> {
    let query = format!("select {} from {} where name = $1", Directory::COLUMNS, Directory::TABLE);
    Ok(sqlx::query_as(ister_db::sql(query)).bind(name).fetch_optional(pool).await?)
}

/// The directories of one type a node owns.
pub async fn find_by_type_and_node(pool: &PgPool, directory_type: &str, node_id: Uuid) -> Result<Vec<Directory>> {
    let query = format!(
        "select {} from {} where directory_type = $1 and node_entity_id = $2",
        Directory::COLUMNS,
        Directory::TABLE
    );
    Ok(sqlx::query_as(ister_db::sql(query)).bind(directory_type).bind(node_id).fetch_all(pool).await?)
}

/// The nodes that can serve a directory: the owner for LOCAL, every node that configured it
/// for S3.
pub async fn find_attached_nodes(pool: &PgPool, directory_id: Uuid) -> Result<Vec<Node>> {
    let query = format!(
        "select {} from {} n join directory_node dn on dn.node_entity_id = n.id where dn.directory_entity_id = $1",
        prefixed("n", Node::COLUMNS),
        Node::TABLE
    );
    Ok(sqlx::query_as(ister_db::sql(query)).bind(directory_id).fetch_all(pool).await?)
}

/// The library directories of every library of one type (PHOTO: where uploads can land), by
/// name.
pub async fn find_library_directories_by_library_type(pool: &PgPool, library_type: &str) -> Result<Vec<Directory>> {
    let query = format!(
        "select {} from {} d join {} l on l.id = d.library_entity_id \
         where d.directory_type = '{TYPE_LIBRARY}' and l.library_type = $1 order by d.name",
        prefixed("d", Directory::COLUMNS),
        Directory::TABLE,
        Library::TABLE
    );
    Ok(sqlx::query_as(ister_db::sql(query)).bind(library_type).fetch_all(pool).await?)
}
