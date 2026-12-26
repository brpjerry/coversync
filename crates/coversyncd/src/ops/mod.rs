//! Shared library management operations used by both HTTP REST handlers
//! (`api`) and the MCP server (`mcp`).

pub mod albums;
pub mod identify;
pub mod import;
pub mod maintenance;
pub mod saves;
pub mod setup;
pub mod tags;

#[cfg(test)]
mod tests;
