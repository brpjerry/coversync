//! Read-only MCP resources exposing coversync server status and setup.

use rmcp::ErrorData as McpError;
use rmcp::model::{ReadResourceResult, Resource, ResourceContents};
use serde_json::{Value, json};

use crate::Shared;
use crate::api::{ApiResult, blocking, current_library_setup, current_status, inbox_response};
use crate::ops::albums::status_counts;

const URI_STATUS: &str = "coversync://status";
const URI_SETUP_LIBRARY: &str = "coversync://setup/library";
const URI_SETUP_INBOX: &str = "coversync://setup/inbox";

pub fn list_resources() -> Vec<Resource> {
    vec![
        Resource::new(URI_STATUS, "coversync-status")
            .with_title("Server Status")
            .with_description(
                "Current daemon version, scan progress, whether files are being hashed, the Library's change counter, and Inbox/Library album counts.",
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
    ]
}

pub async fn status_json(state: &Shared) -> ApiResult<Value> {
    let status = current_status(state).await?;
    let counts = status_counts(state).await?;
    Ok(json!({
        "version": status.version,
        "scan": status.scan,
        "hashes": status.hashes,
        "index": { "library": status.library },
        "counts": counts,
    }))
}

pub async fn library_setup_json(state: &Shared) -> ApiResult<Value> {
    current_library_setup(state).await.map(|setup| json!(setup))
}

pub async fn inbox_setup_json(state: &Shared) -> ApiResult<Value> {
    blocking(state, |s| inbox_response(s, s.lib.inbox_setup()?))
        .await
        .map(|setup| json!(setup))
}

pub async fn read_resource(state: &Shared, uri: &str) -> Result<ReadResourceResult, McpError> {
    let value = match uri {
        URI_STATUS => status_json(state).await,
        URI_SETUP_LIBRARY => library_setup_json(state).await,
        URI_SETUP_INBOX => inbox_setup_json(state).await,
        _ => {
            return Err(McpError::resource_not_found(
                format!("Unknown resource URI '{uri}'."),
                None,
            ));
        }
    }
    .map_err(|e| McpError::internal_error(e.1, None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(value.to_string(), uri).with_mime_type("application/json"),
    ]))
}
