//! JSON-RPC 2.0 and Model Context Protocol (MCP) wire types, schemas, and client config helpers.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// JSON-RPC 2.0 parse error code (`-32700`).
pub const PARSE_ERROR: i64 = -32700;
/// JSON-RPC 2.0 invalid request error code (`-32600`).
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC 2.0 method not found error code (`-32601`).
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC 2.0 invalid params error code (`-32602`).
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC 2.0 internal error code (`-32603`).
pub const INTERNAL_ERROR: i64 = -32603;
/// MCP resource not found error code (`-32002`).
pub const RESOURCE_NOT_FOUND: i64 = -32002;

/// Default MCP protocol version advertised by `notef-mcp`.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// Supported MCP protocol versions for negotiation during `initialize`.
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];

/// Incoming JSON-RPC 2.0 request or notification.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcRequest {
    /// JSON-RPC version string (must be `"2.0"`).
    pub jsonrpc: String,
    /// Request identifier (`None` for notifications, which must produce zero stdout bytes).
    #[serde(default)]
    pub id: Option<Value>,
    /// Method name (e.g. `"initialize"`, `"tools/list"`, `"tools/call"`).
    pub method: String,
    /// Optional structured parameters object.
    #[serde(default)]
    pub params: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcResponse {
    /// JSON-RPC version string (`"2.0"`).
    pub jsonrpc: String,
    /// Request identifier echoed back (`Value::Null` on parse errors).
    pub id: Value,
    /// Result payload on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error object on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    /// Constructs a successful JSON-RPC 2.0 response.
    #[must_use]
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Constructs a JSON-RPC 2.0 error response.
    #[must_use]
    pub fn err(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcError {
    /// Numeric JSON-RPC error code.
    pub code: i64,
    /// Human-readable error message.
    pub message: String,
    /// Optional structured error details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// MCP tool descriptor returned by `tools/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    /// Unique tool name.
    pub name: String,
    /// Human/model-readable tool description.
    pub description: String,
    /// JSON Schema for tool arguments.
    pub input_schema: Value,
}

/// Single content item returned inside an MCP tool call result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolContent {
    /// Content discriminator (`"text"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Text payload.
    pub text: String,
}

/// Result returned by `tools/call`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    /// Content items emitted by the tool.
    pub content: Vec<ToolContent>,
    /// Whether the tool invocation failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

impl CallToolResult {
    /// Builds a successful text/JSON tool result.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ToolContent {
                kind: "text".to_string(),
                text: text.into(),
            }],
            is_error: false,
        }
    }

    /// Builds an error tool result (`isError: true`).
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![ToolContent {
                kind: "text".to_string(),
                text: message.into(),
            }],
            is_error: true,
        }
    }
}

/// MCP resource descriptor returned by `resources/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDefinition {
    /// Resource URI (`notef://vault/overview` or `notef://note/<rel_path>`).
    pub uri: String,
    /// Display name.
    pub name: String,
    /// Short resource description.
    pub description: String,
    /// MIME type (`"application/json"` or `"text/markdown"`).
    pub mime_type: String,
}

/// Resource body returned by `resources/read`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceContent {
    /// Requested resource URI.
    pub uri: String,
    /// MIME type of `text`.
    pub mime_type: String,
    /// UTF-8 resource text.
    pub text: String,
}

/// Prompt argument descriptor returned by `prompts/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptArgument {
    /// Argument name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Whether this argument is required.
    pub required: bool,
}

/// MCP prompt template descriptor returned by `prompts/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptDefinition {
    /// Prompt name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Supported prompt arguments.
    pub arguments: Vec<PromptArgument>,
}

/// Text content inside an MCP prompt message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptMessageContent {
    /// Content discriminator (`"text"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Prompt message text.
    pub text: String,
}

/// Message returned by `prompts/get`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptMessage {
    /// Message role (`"user"` or `"assistant"`).
    pub role: String,
    /// Message content.
    pub content: PromptMessageContent,
}

/// Supported MCP client formats for `print-config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpClient {
    /// Antigravity (`agy`).
    Agy,
    /// Claude Desktop.
    Claude,
    /// Cursor IDE.
    Cursor,
    /// Windsurf IDE.
    Windsurf,
    /// Visual Studio Code.
    Vscode,
}

impl McpClient {
    /// Returns all supported MCP client variants in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::Agy,
            Self::Claude,
            Self::Cursor,
            Self::Windsurf,
            Self::Vscode,
        ]
    }

    /// Canonical CLI identifier for `--client`.
    #[must_use]
    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::Vscode => "vscode",
        }
    }
}

impl FromStr for McpClient {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "agy" | "antigravity" => Ok(Self::Agy),
            "claude" | "claude-desktop" | "claudedesktop" => Ok(Self::Claude),
            "cursor" => Ok(Self::Cursor),
            "windsurf" => Ok(Self::Windsurf),
            "vscode" | "vs-code" => Ok(Self::Vscode),
            other => Err(format!(
                "unknown client `{other}` (expected one of: agy, claude, cursor, windsurf, vscode)"
            )),
        }
    }
}

/// Selects a compatible MCP protocol version given the client's requested version.
#[must_use]
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        for &supported in SUPPORTED_PROTOCOL_VERSIONS {
            if supported == req {
                return supported;
            }
        }
    }
    DEFAULT_PROTOCOL_VERSION
}

/// Builds a pretty-printed JSON MCP client configuration snippet with proper string escaping.
#[must_use]
pub fn build_client_config_json(
    client: McpClient,
    binary_path: &str,
    vault_path: &str,
    read_only: bool,
) -> String {
    let mut args = vec![json!("--vault"), json!(vault_path)];
    if read_only {
        args.push(json!("--read-only"));
    }

    let mut server_obj = Map::new();
    if client == McpClient::Vscode {
        server_obj.insert("type".to_string(), json!("stdio"));
    }
    server_obj.insert("command".to_string(), json!(binary_path));
    server_obj.insert("args".to_string(), Value::Array(args));

    let mut servers_map = Map::new();
    servers_map.insert("notef".to_string(), Value::Object(server_obj));

    let top_key = match client {
        McpClient::Vscode => "servers",
        McpClient::Agy | McpClient::Claude | McpClient::Cursor | McpClient::Windsurf => {
            "mcpServers"
        }
    };

    let mut root = Map::new();
    root.insert(top_key.to_string(), Value::Object(servers_map));
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".to_string())
}

/// Builds the `tools/list` schema descriptors for all 9 NoteF vault tools.
#[must_use]
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "vault_overview".to_string(),
            description: "Return vault summary statistics, folder tree, top tags, total backlinks, and recent notes.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "search_notes".to_string(),
            description: "Search across NoteF notes, headings, #tags, and full note bodies (hydrates cached bodies on demand).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query text." },
                    "mode": {
                        "type": "string",
                        "enum": ["all", "notes", "headings", "tags"],
                        "description": "Search mode filter (default: all)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of hits to return (default: 20)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "query_notes".to_string(),
            description: "Evaluate a native `notef-query` boolean expression (`tag:`, `folder:`, `prop:`, `links-to:`, `linked-from:`, `SORT`, `LIMIT`, `VIEW`).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "notef-query expression string." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "read_note".to_string(),
            description: "Read a Markdown note's full content, frontmatter properties, headings, tags, outgoing links, and incoming backlinks.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Vault-relative path to the note (e.g. `notes/idea.md`)." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "find_related_notes".to_string(),
            description: "Inspect outgoing links, incoming backlinks, shared-tag neighbors, and unlinked prose mentions for a note.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Vault-relative path to the target note." },
                    "include_unlinked_mentions": {
                        "type": "boolean",
                        "description": "Scan other vault notes for unlinked prose mentions (default: true)."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "create_note".to_string(),
            description: "Create a new Markdown note atomically inside the vault, optionally auto-formatting GFM tables.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Vault-relative path for the new note." },
                    "content": { "type": "string", "description": "UTF-8 Markdown content." },
                    "overwrite": { "type": "boolean", "description": "Allow overwriting an existing note (default: false)." },
                    "format_tables": { "type": "boolean", "description": "Auto-format GFM tables in content (default: true)." }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "update_note".to_string(),
            description: "Replace or append content in an existing Markdown note atomically, auto-formatting GFM tables by default.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Vault-relative path of the existing note." },
                    "content": { "type": "string", "description": "Full replacement UTF-8 Markdown content." },
                    "append": { "type": "string", "description": "Text to append to the end of the existing note." },
                    "format_tables": { "type": "boolean", "description": "Auto-format GFM tables in the resulting content (default: true)." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "rename_note".to_string(),
            description: "Rename or move a note within the vault and optionally rewrite incoming [[wikilinks]] across the vault.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "old_path": { "type": "string", "description": "Current vault-relative note path." },
                    "new_path": { "type": "string", "description": "Destination vault-relative note path." },
                    "update_backlinks": { "type": "boolean", "description": "Rewrite incoming [[wikilinks]] and ![[embeds]] (default: true)." }
                },
                "required": ["old_path", "new_path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "link_unlinked_mentions".to_string(),
            description: "Convert unlinked prose mentions of a target note into [[wikilinks]] safely across the vault.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target_path": { "type": "string", "description": "Vault-relative path of the target note to link to." },
                    "source_path": { "type": "string", "description": "Optional single source note path to restrict conversion." },
                    "dry_run": { "type": "boolean", "description": "Preview conversions without modifying files (default: false)." }
                },
                "required": ["target_path"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Builds the `prompts/list` definitions exposed by `notef-mcp`.
#[must_use]
pub fn prompt_definitions() -> Vec<PromptDefinition> {
    vec![
        PromptDefinition {
            name: "write_meaningful_note".to_string(),
            description: "Draft a well-structured, linked NoteF Markdown note with YAML frontmatter, headings, tags, and [[wikilinks]].".to_string(),
            arguments: vec![
                PromptArgument {
                    name: "topic".to_string(),
                    description: "Core subject or title of the note.".to_string(),
                    required: true,
                },
                PromptArgument {
                    name: "folder".to_string(),
                    description: "Optional target vault folder (e.g. `research/`).".to_string(),
                    required: false,
                },
                PromptArgument {
                    name: "tags".to_string(),
                    description: "Optional comma-separated tags.".to_string(),
                    required: false,
                },
            ],
        },
        PromptDefinition {
            name: "synthesize_research_table".to_string(),
            description: "Synthesize vault notes on a topic into an aligned GFM Markdown comparison table with [[wikilink]] citations.".to_string(),
            arguments: vec![
                PromptArgument {
                    name: "topic".to_string(),
                    description: "Topic or `notef-query` scope to synthesize.".to_string(),
                    required: true,
                },
                PromptArgument {
                    name: "columns".to_string(),
                    description: "Optional comma-separated column names for the comparison table.".to_string(),
                    required: false,
                },
            ],
        },
    ]
}

/// Encodes a vault-relative path as a `notef://note/<rel_path>` URI, preserving `/` separators.
#[must_use]
pub fn encode_note_uri(rel_path: &str) -> String {
    let mut out = String::with_capacity("notef://note/".len() + rel_path.len());
    out.push_str("notef://note/");
    for byte in rel_path.bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(hex_upper(byte >> 4));
            out.push(hex_upper(byte & 0x0F));
        }
    }
    out
}

/// Extracts and percent-decodes `<rel_path>` from a `notef://note/<rel_path>` URI.
pub fn decode_note_uri(uri: &str) -> Result<String, String> {
    let raw_encoded = uri
        .strip_prefix("notef://note/")
        .ok_or_else(|| format!("unsupported resource URI `{uri}`"))?;
    if raw_encoded.is_empty() {
        return Err("note resource URI path cannot be empty".to_string());
    }
    percent_decode_utf8(raw_encoded)
}

fn percent_decode_utf8(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("truncated percent-encoding in resource URI".to_string());
            }
            let hi = from_hex(bytes[i + 1])
                .ok_or_else(|| "invalid hex digit in resource URI".to_string())?;
            let lo = from_hex(bytes[i + 2])
                .ok_or_else(|| "invalid hex digit in resource URI".to_string())?;
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| "resource URI path is not valid UTF-8".to_string())
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_rpc_notification_deserializes_with_none_id_and_parse_error_uses_null_id() {
        let notif: JsonRpcRequest =
            serde_json::from_str(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .expect("parse notification");
        assert!(notif.id.is_none());
        assert_eq!(notif.method, "notifications/initialized");

        let err_resp = JsonRpcResponse::err(Value::Null, PARSE_ERROR, "Parse error", None);
        let json_str = serde_json::to_string(&err_resp).expect("serialize error");
        let parsed: Value = serde_json::from_str(&json_str).expect("reparse");
        assert_eq!(parsed["id"], Value::Null);
        assert_eq!(parsed["error"]["code"], PARSE_ERROR);
    }

    #[test]
    fn client_config_json_escapes_windows_backslashes_and_quotes_for_all_clients() {
        let bin = r#"C:\Tools\NoteF\"bin"\notef-mcp.exe"#;
        let vault = r#"C:\Users\Alice\My "Vault""#;

        for &client in McpClient::all() {
            let raw = build_client_config_json(client, bin, vault, true);
            let parsed: Value = serde_json::from_str(&raw).expect("valid JSON");
            if client == McpClient::Vscode {
                assert_eq!(parsed["servers"]["notef"]["type"], "stdio");
                assert_eq!(parsed["servers"]["notef"]["command"], bin);
                assert_eq!(
                    parsed["servers"]["notef"]["args"],
                    json!(["--vault", vault, "--read-only"])
                );
            } else {
                assert_eq!(parsed["mcpServers"]["notef"]["command"], bin);
                assert_eq!(
                    parsed["mcpServers"]["notef"]["args"],
                    json!(["--vault", vault, "--read-only"])
                );
            }
        }
    }

    #[test]
    fn uri_roundtrip_and_percent_decoded_traversal_detection() {
        let uri = encode_note_uri("folder/my note #1.md");
        assert_eq!(uri, "notef://note/folder/my%20note%20%231.md");
        assert_eq!(
            decode_note_uri(&uri).expect("decode"),
            "folder/my note #1.md"
        );
        assert_eq!(
            decode_note_uri("notef://note/%2e%2e/secret.md").expect("decode traversal"),
            "../secret.md"
        );
        assert!(decode_note_uri("notef://note/%ZZ").is_err());
    }
}
