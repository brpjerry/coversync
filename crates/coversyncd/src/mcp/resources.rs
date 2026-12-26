//! Read-only MCP resources exposing coversync server status, setup, and tag
//! catalog metadata.

use rmcp::ErrorData as McpError;
use rmcp::model::{ReadResourceResult, Resource, ResourceContents};
use serde_json::json;

use crate::Shared;
use crate::api::{blocking, inbox_response, setup_response};
use crate::ops::albums::status_counts;

pub const URI_STATUS: &str = "coversync://status";
pub const URI_SETUP_LIBRARY: &str = "coversync://setup/library";
pub const URI_SETUP_INBOX: &str = "coversync://setup/inbox";
pub const URI_CATALOG_TAGS: &str = "coversync://catalog/tags";

pub fn list_resources() -> Vec<Resource> {
    vec![
        Resource::new(URI_STATUS, "coversync-status")
            .with_title("Server Status")
            .with_description(
                "Current daemon version, scan/hash progress, the Library's change counter, and Inbox/Library album counts.",
            )
            .with_mime_type("application/json"),
        Resource::new(URI_SETUP_LIBRARY, "coversync-library-setup")
            .with_title("Library Setup")
            .with_description(
                "Active Library rules, folder structure template, collections, custom tags, splitter, and substitutions.",
            )
            .with_mime_type("application/json"),
        Resource::new(URI_SETUP_INBOX, "coversync-inbox-setup")
            .with_title("Inbox Setup")
            .with_description(
                "Inbox ingest mode, autofill rules, Smart suggestion settings, trash settings, and hidden stats (secrets redacted).",
            )
            .with_mime_type("application/json"),
        Resource::new(URI_CATALOG_TAGS, "coversync-tag-catalog")
            .with_title("Tag Catalog")
            .with_description(
                "All recognized built-in and custom tag kinds, groups, album-wide kinds, template variables, and editability rules.",
            )
            .with_mime_type("application/json"),
    ]
}

fn text_json(uri: &str, value: serde_json::Value) -> Result<ReadResourceResult, McpError> {
    let text = serde_json::to_string_pretty(&value)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ]))
}

pub async fn status_json(state: &Shared) -> Result<serde_json::Value, McpError> {
    let scan = state
        .progress
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let hashes = state
        .hashes
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let library = blocking(state, |s| s.lib.library_version())
        .await
        .map_err(|e| McpError::internal_error(e.1, None))?;
    let counts = status_counts(state)
        .await
        .map_err(|e| McpError::internal_error(e.1, None))?;
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "scan": scan,
        "hashes": hashes,
        "index": { "library": library },
        "counts": counts,
    }))
}

pub async fn library_setup_json(state: &Shared) -> Result<serde_json::Value, McpError> {
    let resp = blocking(state, |s| {
        Ok(setup_response(
            s.lib.library_setup()?,
            false,
            s.lib.library_problem()?,
        ))
    })
    .await
    .map_err(|e| McpError::internal_error(e.1, None))?;
    serde_json::to_value(resp)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))
}

pub async fn inbox_setup_json(state: &Shared) -> Result<serde_json::Value, McpError> {
    let resp = blocking(state, |s| inbox_response(s, s.lib.inbox_setup()?))
        .await
        .map_err(|e| McpError::internal_error(e.1, None))?;
    serde_json::to_value(resp)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))
}

pub async fn catalog_json(state: &Shared) -> Result<serde_json::Value, McpError> {
    let resp = blocking(state, |s| {
        Ok(setup_response(
            s.lib.library_setup()?,
            false,
            s.lib.library_problem()?,
        ))
    })
    .await
    .map_err(|e| McpError::internal_error(e.1, None))?;
    Ok(json!({
        "groups": resp.groups,
        "kinds": resp.kinds,
        "essentials": resp.essentials,
        "album_kinds": resp.album_kinds,
        "not_editable": resp.not_editable,
        "variables": resp.variables,
        "art_file_names": resp.art_file_names,
        "structure_uses": resp.structure_uses,
        "structure_requires": resp.structure_requires,
    }))
}

pub async fn read_resource(state: &Shared, uri: &str) -> Result<ReadResourceResult, McpError> {
    match uri {
        URI_STATUS => text_json(uri, status_json(state).await?),
        URI_SETUP_LIBRARY => text_json(uri, library_setup_json(state).await?),
        URI_SETUP_INBOX => text_json(uri, inbox_setup_json(state).await?),
        URI_CATALOG_TAGS => text_json(uri, catalog_json(state).await?),
        _ => Err(McpError::resource_not_found(
            format!("Unknown resource URI '{uri}'."),
            None,
        )),
    }
}
