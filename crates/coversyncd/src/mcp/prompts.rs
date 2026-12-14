//! Reusable MCP prompt workflows encoding coversync domain conventions.

use rmcp::ErrorData as McpError;
use rmcp::model::{GetPromptResult, JsonObject, Prompt, PromptArgument, PromptMessage, Role};

pub fn list_prompts() -> Vec<Prompt> {
    vec![
        Prompt::new(
            "triage_inbox",
            Some("Review Inbox albums, identify them on MusicBrainz, inspect covers, and plan imports."),
            Some(vec![
                PromptArgument::new("focus")
                    .with_title("Focus")
                    .with_description(
                        "Optional triage focus: 'needs_attention', 'recent', or a search query.",
                    )
                    .with_required(false),
            ]),
        )
        .with_title("Triage Inbox"),
        Prompt::new(
            "audit_library",
            Some("Audit Library albums for missing tags, incomplete tracklists, missing cover art, inconsistent tag values, or misplaced folders."),
            Some(vec![
                PromptArgument::new("scope")
                    .with_title("Scope")
                    .with_description(
                        "Optional audit scope: 'tags', 'art', 'structure', or 'all' (default).",
                    )
                    .with_required(false),
            ]),
        )
        .with_title("Audit Library"),
        Prompt::new(
            "organize_collection",
            Some("Find Library albums matching a theme, franchise, or criteria and organize them into a collection or custom tag."),
            Some(vec![
                PromptArgument::new("goal")
                    .with_title("Goal")
                    .with_description(
                        "Description of which albums to group and which collection/custom tag to assign.",
                    )
                    .with_required(true),
            ]),
        )
        .with_title("Organize Collection"),
    ]
}

fn arg_str<'a>(args: Option<&'a JsonObject>, key: &str) -> Option<&'a str> {
    args.and_then(|map| map.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn get_prompt(name: &str, args: Option<&JsonObject>) -> Result<GetPromptResult, McpError> {
    match name {
        "triage_inbox" => {
            let focus = arg_str(args, "focus").unwrap_or("recent");
            let text = format!(
                "Help me triage my coversync Inbox (focus: {focus}).\n\n\
                 Follow this workflow:\n\
                 1. Call `get_setup` to learn the required tags, folder structure, collections, custom tags, and multi-value separator.\n\
                 2. Call `list_albums` with `collection: \"inbox\"` (apply `needs_attention: true`, `sort: \"recent\"`, or `query` based on the focus).\n\
                 3. For candidate albums, inspect tags with `get_album` and cover art with `get_album_cover`.\n\
                 4. Run `identify_album` to check AcoustID/MusicBrainz Smart suggestions; inspect `get_musicbrainz_cover` when cover art is missing or looks low quality.\n\
                 5. Summarize your proposed tag fixes, collection/custom-tag choices, and any ambiguous matches or missing tracks before importing."
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Guided Inbox triage and import planning workflow"),
            )
        }
        "audit_library" => {
            let scope = arg_str(args, "scope").unwrap_or("all");
            let text = format!(
                "Audit my coversync Library (scope: {scope}).\n\n\
                 Follow this workflow:\n\
                 1. Call `get_status` and `get_setup` to check overall counts and active rules.\n\
                 2. Call `list_tag_values` on `collection: \"library\"` for `needs_attention`, `genre`, `collection`, and any configured custom tags to spot inconsistencies (casing variants, near-duplicates, uncategorized albums).\n\
                 3. Call `list_albums` on `collection: \"library\"` with `needs_attention: true` (this includes incomplete albums), then separately with `missing_cover: true`, to find problem albums.\n\
                 4. Present a prioritized report grouped by issue type and propose concrete cleanup steps before making any edits."
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Guided Library health and consistency audit"),
            )
        }
        "organize_collection" => {
            let goal = arg_str(args, "goal").ok_or_else(|| {
                McpError::invalid_params("Missing required prompt argument 'goal'.", None)
            })?;
            let text = format!(
                "Help me organize my coversync Library for this goal: {goal}\n\n\
                 Follow this workflow:\n\
                 1. Call `get_setup` to see existing `collections` and `custom_tags`.\n\
                 2. Use `list_tag_values` and `list_albums` (with `collection: \"library\"`) to find every matching album and check what collection/custom tag values they already have.\n\
                 3. List the matched albums (with any borderline cases called out separately) and propose the exact collection/custom tag updates before applying changes."
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Guided Library collection and custom-tag organization"),
            )
        }
        _ => Err(McpError::invalid_params(
            format!("Unknown prompt '{name}'."),
            None,
        )),
    }
}
