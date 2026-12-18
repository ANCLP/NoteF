//! Synchronous line-delimited JSON-RPC 2.0 stdio transport and MCP request dispatcher.

use std::io::{self, BufRead, BufReader, BufWriter, Write};

use serde_json::{json, Value};

use crate::protocol::{
    decode_note_uri, encode_note_uri, negotiate_protocol_version, prompt_definitions,
    tool_definitions, JsonRpcRequest, JsonRpcResponse, PromptMessage, PromptMessageContent,
    ResourceContent, ResourceDefinition, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST,
    METHOD_NOT_FOUND, PARSE_ERROR, RESOURCE_NOT_FOUND,
};
use crate::tools::{ResourceReadError, ToolDispatchError, VaultEngine};

/// Runs the synchronous line-delimited JSON-RPC 2.0 server loop over `stdin` and `stdout`.
///
/// Diagnostic messages are written exclusively to `stderr`; notifications (`id.is_none()`)
/// never emit bytes to `stdout`, and each response flushes `stdout` once.
pub fn run_stdio_server(engine: &mut VaultEngine) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    run_reader_writer_loop(engine, &mut reader, &mut writer)
}

/// Executes the line-delimited JSON-RPC 2.0 loop over arbitrary `BufRead` and `Write` streams.
pub fn run_reader_writer_loop<R: BufRead, W: Write>(
    engine: &mut VaultEngine,
    reader: &mut R,
    writer: &mut W,
) -> io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes_read = reader.read_line(&mut line)?;
        if bytes_read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(response) = handle_json_line(engine, trimmed) {
            let encoded = serde_json::to_string(&response)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            writer.write_all(encoded.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Parses and dispatches a single JSON-RPC 2.0 line, returning `None` for notifications.
pub fn handle_json_line(engine: &mut VaultEngine, line: &str) -> Option<JsonRpcResponse> {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(req) => req,
        Err(err) => {
            return Some(JsonRpcResponse::err(
                Value::Null,
                PARSE_ERROR,
                format!("Parse error: {err}"),
                None,
            ));
        }
    };

    // Notifications (id.is_none(), including notifications/initialized) must produce zero stdout bytes.
    let id = req.id.clone()?;

    if req.jsonrpc != "2.0" {
        return Some(JsonRpcResponse::err(
            id,
            INVALID_REQUEST,
            "Invalid Request: `jsonrpc` must be \"2.0\"",
            None,
        ));
    }

    Some(dispatch_request(engine, id, &req.method, req.params))
}

fn dispatch_request(
    engine: &mut VaultEngine,
    id: Value,
    method: &str,
    params: Option<Value>,
) -> JsonRpcResponse {
    match method {
        "initialize" => handle_initialize(id, params),
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tools_call(engine, id, params),
        "resources/list" => handle_resources_list(engine, id),
        "resources/read" => handle_resources_read(engine, id, params),
        "prompts/list" => JsonRpcResponse::ok(id, json!({ "prompts": prompt_definitions() })),
        "prompts/get" => handle_prompts_get(id, params),
        other => JsonRpcResponse::err(
            id,
            METHOD_NOT_FOUND,
            format!("Method not found: `{other}`"),
            None,
        ),
    }
}

fn handle_initialize(id: Value, params: Option<Value>) -> JsonRpcResponse {
    let requested_version = params
        .as_ref()
        .and_then(|p| p.get("protocolVersion"))
        .and_then(Value::as_str);
    let protocol_version = negotiate_protocol_version(requested_version);

    JsonRpcResponse::ok(
        id,
        json!({
            "protocolVersion": protocol_version,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false },
                "prompts": { "listChanged": false }
            },
            "serverInfo": {
                "name": "notef-mcp",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": "Local-first NoteF Markdown vault MCP server. Paths are strictly sandboxed to the configured vault root."
        }),
    )
}

fn handle_tools_call(
    engine: &mut VaultEngine,
    id: Value,
    params: Option<Value>,
) -> JsonRpcResponse {
    let Some(params_val) = params else {
        return JsonRpcResponse::err(id, INVALID_PARAMS, "missing params for tools/call", None);
    };
    let Some(name) = params_val.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(
            id,
            INVALID_PARAMS,
            "tools/call requires string `name`",
            None,
        );
    };
    let arguments = params_val.get("arguments").cloned().unwrap_or(Value::Null);

    match engine.call_tool(name, arguments) {
        Ok(result) => JsonRpcResponse::ok(
            id,
            serde_json::to_value(result).unwrap_or_else(|_| json!({ "isError": true })),
        ),
        Err(ToolDispatchError::InvalidParams(msg)) => {
            JsonRpcResponse::err(id, INVALID_PARAMS, msg, None)
        }
        Err(ToolDispatchError::ToolFailure(msg)) => {
            JsonRpcResponse::err(id, INTERNAL_ERROR, msg, None)
        }
    }
}

fn handle_resources_list(engine: &mut VaultEngine, id: Value) -> JsonRpcResponse {
    let notes = match engine.list_note_resources() {
        Ok(list) => list,
        Err(err) => {
            return JsonRpcResponse::err(id, INTERNAL_ERROR, err, None);
        }
    };

    let mut resources = Vec::with_capacity(notes.len() + 1);
    resources.push(ResourceDefinition {
        uri: "notef://vault/overview".to_string(),
        name: "Vault Overview".to_string(),
        description:
            "Summary statistics, folder tree, top tags, and recent notes for the NoteF vault."
                .to_string(),
        mime_type: "application/json".to_string(),
    });
    for (rel_path, title) in notes {
        resources.push(ResourceDefinition {
            uri: encode_note_uri(&rel_path),
            name: title,
            description: format!("Markdown note `{rel_path}`"),
            mime_type: "text/markdown".to_string(),
        });
    }

    JsonRpcResponse::ok(id, json!({ "resources": resources }))
}

fn handle_resources_read(
    engine: &mut VaultEngine,
    id: Value,
    params: Option<Value>,
) -> JsonRpcResponse {
    let Some(uri) = params
        .as_ref()
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
    else {
        return JsonRpcResponse::err(
            id,
            INVALID_PARAMS,
            "resources/read requires string `uri`",
            None,
        );
    };

    if uri == "notef://vault/overview" {
        return match engine.vault_overview_value() {
            Ok(overview) => {
                let text = serde_json::to_string_pretty(&overview)
                    .unwrap_or_else(|_| overview.to_string());
                let content = ResourceContent {
                    uri: uri.to_string(),
                    mime_type: "application/json".to_string(),
                    text,
                };
                JsonRpcResponse::ok(id, json!({ "contents": [content] }))
            }
            Err(err) => JsonRpcResponse::err(id, INTERNAL_ERROR, err, None),
        };
    }

    let decoded_rel = match decode_note_uri(uri) {
        Ok(rel) => rel,
        Err(err) => return JsonRpcResponse::err(id, INVALID_PARAMS, err, None),
    };

    match engine.read_note_resource(&decoded_rel) {
        Ok(text) => {
            let content = ResourceContent {
                uri: uri.to_string(),
                mime_type: "text/markdown".to_string(),
                text,
            };
            JsonRpcResponse::ok(id, json!({ "contents": [content] }))
        }
        Err(ResourceReadError::InvalidUri(msg)) => {
            JsonRpcResponse::err(id, INVALID_PARAMS, msg, None)
        }
        Err(ResourceReadError::NotFound(msg)) => {
            JsonRpcResponse::err(id, RESOURCE_NOT_FOUND, msg, None)
        }
        Err(ResourceReadError::Internal(msg)) => {
            JsonRpcResponse::err(id, INTERNAL_ERROR, msg, None)
        }
    }
}

fn handle_prompts_get(id: Value, params: Option<Value>) -> JsonRpcResponse {
    let Some(params_val) = params else {
        return JsonRpcResponse::err(id, INVALID_PARAMS, "missing params for prompts/get", None);
    };
    let Some(name) = params_val.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(
            id,
            INVALID_PARAMS,
            "prompts/get requires string `name`",
            None,
        );
    };
    let args = params_val.get("arguments").and_then(Value::as_object);

    match name {
        "write_meaningful_note" => {
            let topic = args
                .and_then(|m| m.get("topic"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(topic) = topic else {
                return JsonRpcResponse::err(
                    id,
                    INVALID_PARAMS,
                    "prompt `write_meaningful_note` requires non-empty `topic` argument",
                    None,
                );
            };
            let folder = args
                .and_then(|m| m.get("folder"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("(vault root or appropriate subfolder)");
            let tags = args
                .and_then(|m| m.get("tags"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("(choose concise #tags matching existing vault tags)");

            let prompt_text = format!(
                "Write a well-structured NoteF Markdown note on the topic `{topic}`.\n\
                Target folder: {folder}\n\
                Suggested tags: {tags}\n\n\
                Workflow:\n\
                1. Call `vault_overview` and `search_notes` to inspect existing notes, naming conventions, and related concepts.\n\
                2. Include clean YAML frontmatter (`title`, `tags`, `aliases` if helpful).\n\
                3. Structure the body with concise ATX headings (`#`, `##`), clear synthesis, and `[[wikilinks]]` to existing related notes.\n\
                4. Persist the note via `create_note` (tables are auto-formatted) and verify related backlinks."
            );
            let msg = PromptMessage {
                role: "user".to_string(),
                content: PromptMessageContent {
                    kind: "text".to_string(),
                    text: prompt_text,
                },
            };
            JsonRpcResponse::ok(
                id,
                json!({
                    "description": "Draft a linked NoteF Markdown note.",
                    "messages": [msg],
                }),
            )
        }
        "synthesize_research_table" => {
            let topic = args
                .and_then(|m| m.get("topic"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(topic) = topic else {
                return JsonRpcResponse::err(
                    id,
                    INVALID_PARAMS,
                    "prompt `synthesize_research_table` requires non-empty `topic` argument",
                    None,
                );
            };
            let columns = args
                .and_then(|m| m.get("columns"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Note, Key Idea, Tags, Tradeoffs");

            let prompt_text = format!(
                "Synthesize vault research on `{topic}` into a clean GitHub Flavored Markdown comparison table.\n\
                Requested columns: {columns}\n\n\
                Workflow:\n\
                1. Use `search_notes` and `query_notes` to gather relevant notes, then inspect key notes via `read_note`.\n\
                2. Build a concise GFM Markdown table citing each source note with `[[wikilink]]` syntax.\n\
                3. Save or update a summary note via `create_note` or `update_note` (GFM table columns are aligned automatically)."
            );
            let msg = PromptMessage {
                role: "user".to_string(),
                content: PromptMessageContent {
                    kind: "text".to_string(),
                    text: prompt_text,
                },
            };
            JsonRpcResponse::ok(
                id,
                json!({
                    "description": "Synthesize vault notes into an aligned GFM comparison table.",
                    "messages": [msg],
                }),
            )
        }
        other => JsonRpcResponse::err(
            id,
            INVALID_PARAMS,
            format!("unknown prompt `{other}`"),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn loop_handles_notifications_and_malformed_json_without_crashing() -> io::Result<()> {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("notef_mcp_srv_{}_{seq}", std::process::id()));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("home.md"), "# Home\nHello MCP\n")?;

        let mut engine = VaultEngine::open(&dir, true).expect("open");

        let input = concat!(
            "not valid json\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"resources/read\",\"params\":{\"uri\":\"notef://note/%2e%2e/secret.md\"}}\n"
        );
        let mut reader = Cursor::new(input.as_bytes());
        let mut out = Vec::new();
        run_reader_writer_loop(&mut engine, &mut reader, &mut out)?;

        let out_str = String::from_utf8(out).expect("utf8");
        let lines: Vec<&str> = out_str.lines().collect();
        // Notification produced 0 lines; 3 lines expected (ParseError, initialize, resources/read error)
        assert_eq!(lines.len(), 3);

        let r0: Value = serde_json::from_str(lines[0]).expect("line 0");
        assert_eq!(r0["id"], Value::Null);
        assert_eq!(r0["error"]["code"], PARSE_ERROR);

        let r1: Value = serde_json::from_str(lines[1]).expect("line 1");
        assert_eq!(r1["id"], 1);
        assert_eq!(r1["result"]["serverInfo"]["name"], "notef-mcp");

        let r2: Value = serde_json::from_str(lines[2]).expect("line 2");
        assert_eq!(r2["id"], 2);
        assert_eq!(r2["error"]["code"], INVALID_PARAMS);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
