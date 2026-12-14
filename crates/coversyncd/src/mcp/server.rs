//! `rmcp::ServerHandler` implementation for coversync.

use std::sync::Arc;

use rmcp::ErrorData as McpError;
use rmcp::handler::server::ServerHandler;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{
    GetPromptRequestParams, GetPromptResponse, Implementation, InitializeResult, ListPromptsResult,
    ListResourcesResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse,
    ServerCapabilities,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::tool_handler;

use super::{prompts, resources};
use crate::Shared;

const INSTRUCTIONS: &str = "\
coversync manages a two-stage music library:
- Inbox: unmanaged music files (read-only on disk; tags are edited during import).
- Library: managed music organized by a folder structure template and tag/art rules.

Recommended workflow:
1. Call `get_setup` or read `coversync://setup/library` to see required tags, folder structure, collections, custom tags, and the multi-value separator.
2. Use `list_albums` (filters given together are ANDed) and `list_tag_values` for auditing instead of fetching every album.
3. Inspect albums with `get_album` (compacted tags + `version`) and visually verify covers with `get_album_cover` / `get_musicbrainz_cover`.
4. For Inbox albums, use `identify_album` for Smart suggestions, call `plan_import` to verify `ready: true`, then `import_album`.
5. For Library edits, preview file moves with `dry_run: true` (`update_album_tags`, `batch_update_albums`, `restructure_library`) and pass the album's `version` from `get_album` so concurrent web UI edits are never silently overwritten.";

#[derive(Clone)]
pub struct CoversyncMcp {
    pub(crate) state: Shared,
    tool_router: Arc<ToolRouter<Self>>,
}

impl CoversyncMcp {
    pub fn new(state: Shared, tool_router: Arc<ToolRouter<Self>>) -> Self {
        Self { state, tool_router }
    }

    pub fn build_tool_router() -> ToolRouter<Self> {
        Self::tool_router()
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for CoversyncMcp {
    fn get_info(&self) -> InitializeResult {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_prompts()
            .build();
        InitializeResult::new(capabilities)
            .with_server_info(Implementation::new("coversync", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        rmcp::handler::server::common::reject_cursor(request.as_ref())?;
        Ok(ListResourcesResult::with_all_items(
            resources::list_resources(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        resources::read_resource(&self.state, &request.uri)
            .await
            .map(Into::into)
    }

    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        rmcp::handler::server::common::reject_cursor(request.as_ref())?;
        Ok(ListPromptsResult::with_all_items(prompts::list_prompts()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        prompts::get_prompt(&request.name, request.arguments.as_ref()).map(Into::into)
    }
}
