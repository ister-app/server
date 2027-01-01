//! Directories, the nodes that serve them, and the kinds a directory and a library are of.

use std::collections::HashMap;

use ister_db::rows::{Directory, Library, Node};
use serde_json::json;
use sqlx::{FromRow, Row};
use uuid::Uuid;

use super::support::video_browse::{parent_row, prefixed};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::resolvers::entity;
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers
        .field("Image", "directory", directory)
        .field("MediaFile", "directory", directory)
        .field("Directory", "node", node)
        .field("Directory", "servingNode", serving_node)
        .field("Directory", "storageKind", storage_kind)
        .field("Directory", "attachedNodes", attached_nodes)
        .field("Directory", "library", library)
        .field("Directory", "type", directory_type)
        .field("Library", "type", library_type);
}

async fn directory(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Directory>(&call, Directory::TABLE, Directory::COLUMNS, "directoryEntityId").await
}

/// The node that owns a directory on a disk; an S3 directory has none.
async fn node(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Node>(&call, Node::TABLE, Node::COLUMNS, "nodeEntityId").await
}

async fn library(call: Call<'_, App>) -> ApiResult<Json> {
    parent_row::<Library>(&call, Library::TABLE, Library::COLUMNS, "libraryEntityId").await
}

async fn storage_kind(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(json!(call.parent_field::<Option<String>>("storageKind")?.unwrap_or_else(|| "LOCAL".to_string())))
}

async fn directory_type(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(call.parent.get("directoryType").cloned().unwrap_or(Json::Null))
}

async fn library_type(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(call.parent.get("libraryType").cloned().unwrap_or(Json::Null))
}

/// The nodes attached to the directory of this call, by name.
async fn attached(call: &Call<'_, App>) -> ApiResult<Vec<Json>> {
    let directory: Uuid = call.parent_field("id")?;
    let pool = &call.state.pool;
    let nodes = call
        .batch
        .load("Directory.attachedNodes", directory, |directories| async move {
            let rows = sqlx::query(ister_db::sql(format!(
                "select dn.directory_entity_id as directory_key, {}
                 from directory_node dn join node_entity n on n.id = dn.node_entity_id
                 where dn.directory_entity_id = any($1) order by n.name, n.id",
                prefixed(Node::COLUMNS, "n")
            )))
            .bind(directories)
            .fetch_all(pool)
            .await?;
            let mut lists: HashMap<Uuid, Vec<Json>> = HashMap::new();
            for row in &rows {
                lists.entry(row.try_get("directory_key")?).or_default().push(entity(&Node::from_row(row)?)?);
            }
            Ok(lists.into_iter().map(|(directory, list)| (directory, Json::Array(list))).collect())
        })
        .await?;
    Ok(match nodes {
        Json::Array(nodes) => nodes,
        _ => Vec::new(),
    })
}

async fn attached_nodes(call: Call<'_, App>) -> ApiResult<Json> {
    Ok(Json::Array(attached(&call).await?))
}

/// Where a client streams the files of the directory from: the owner of a directory on a
/// disk. An S3 directory is served by every node attached to it, and the node the client is
/// talking to already is the natural choice when it is one of them.
async fn serving_node(call: Call<'_, App>) -> ApiResult<Json> {
    if call.parent_field::<Option<Uuid>>("nodeEntityId")?.is_some() {
        return node(call).await;
    }
    let mut attached = attached(&call).await?;
    let this_node = ister_domain::nodes::find_by_name(&call.state.pool, &call.state.node_name).await?;
    if let Some(this_node) = &this_node {
        let id = json!(this_node.id);
        if let Some(found) = attached.iter().position(|node| node["id"] == id) {
            return Ok(attached.swap_remove(found));
        }
    }
    if !attached.is_empty() {
        return Ok(attached.swap_remove(0));
    }
    match this_node {
        Some(this_node) => entity(&this_node),
        None => Err(ApiError::internal(anyhow::anyhow!("node {} has no row", call.state.node_name))),
    }
}
