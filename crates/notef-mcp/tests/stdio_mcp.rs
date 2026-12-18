use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static INTEG_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempVault {
    root: PathBuf,
}

impl TempVault {
    fn new(label: &str) -> std::io::Result<Self> {
        let seq = INTEG_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "notef_mcp_integ_{label}_{}_{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir)?;
        Ok(Self { root: dir })
    }
}

impl Drop for TempVault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn notef_mcp_bin() -> &'static str {
    env!("CARGO_BIN_EXE_notef-mcp")
}

fn send_line(stdin: &mut std::process::ChildStdin, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

fn send_and_recv(
    stdin: &mut std::process::ChildStdin,
    reader: &mut BufReader<std::process::ChildStdout>,
    req: &str,
) -> std::io::Result<Value> {
    send_line(stdin, req)?;
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    assert!(n > 0, "expected JSON-RPC response line for: {req}");
    Ok(serde_json::from_str(line.trim()).expect("valid JSON response"))
}

#[test]
fn stdio_handshake_all_nine_tools_resources_prompts_and_malformed_recovery() -> std::io::Result<()>
{
    let vault = TempVault::new("full")?;
    fs::create_dir_all(vault.root.join("research"))?;
    fs::write(
        vault.root.join("alpha.md"),
        "---\ntags: [rust, mcp]\naliases: [Alpha Engine]\n---\n# Alpha\nCore design.\n",
    )?;
    fs::write(
        vault.root.join("research/my note.md"),
        "---\ntags: [rust]\n---\n# My Note\nDiscusses Alpha and [[alpha]].\n",
    )?;

    let mut child = Command::new(notef_mcp_bin())
        .arg("--vault")
        .arg(&vault.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    // 1. Malformed JSON line emits -32700 with id: null and keeps loop alive
    let parse_err = send_and_recv(&mut stdin, &mut reader, "{bad json")?;
    assert_eq!(parse_err["id"], Value::Null);
    assert_eq!(parse_err["error"]["code"], -32700);

    // 2. Initialize handshake
    let init = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05", "clientInfo": { "name": "test" } }
        })
        .to_string(),
    )?;
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "notef-mcp");

    // 3. notifications/initialized must produce zero bytes on stdout (verified by next response id=2)
    send_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
    )?;

    // 4. tools/list lists all 9 tools
    let tools_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string(),
    )?;
    assert_eq!(tools_resp["id"], 2);
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 9);

    // 5. resources/list & resources/read (overview + note with space + traversal rejection)
    let res_list = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }).to_string(),
    )?;
    let resources = res_list["result"]["resources"]
        .as_array()
        .expect("resources array");
    assert!(resources
        .iter()
        .any(|r| r["uri"] == "notef://vault/overview"));
    assert!(resources
        .iter()
        .any(|r| r["uri"] == "notef://note/research/my%20note.md"));

    let res_note = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "resources/read",
            "params": { "uri": "notef://note/research/my%20note.md" }
        })
        .to_string(),
    )?;
    assert!(res_note["result"]["contents"][0]["text"]
        .as_str()
        .expect("text")
        .contains("Discusses Alpha"));

    let res_trav = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "resources/read",
            "params": { "uri": "notef://note/%2e%2e/secret.md" }
        })
        .to_string(),
    )?;
    assert_eq!(res_trav["error"]["code"], -32602);

    // 6. prompts/list & prompts/get
    let prompts_list = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({ "jsonrpc": "2.0", "id": 6, "method": "prompts/list" }).to_string(),
    )?;
    let prompts = prompts_list["result"]["prompts"]
        .as_array()
        .expect("prompts");
    assert_eq!(prompts.len(), 2);

    let prompt_get = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "prompts/get",
            "params": { "name": "write_meaningful_note", "arguments": { "topic": "Rust MCP" } }
        })
        .to_string(),
    )?;
    assert!(prompt_get["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("prompt text")
        .contains("Rust MCP"));

    // 7. Read/query/search/related tools
    let overview = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": { "name": "vault_overview", "arguments": {} }
        })
        .to_string(),
    )?;
    assert!(overview["result"]["content"][0]["text"]
        .as_str()
        .expect("overview")
        .contains("\"note_count\": 2"));

    let search = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": { "name": "search_notes", "arguments": { "query": "Discusses" } }
        })
        .to_string(),
    )?;
    assert!(search["result"]["content"][0]["text"]
        .as_str()
        .expect("search")
        .contains("research/my note.md"));

    let query = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "query_notes", "arguments": { "query": "tag:#mcp" } }
        })
        .to_string(),
    )?;
    assert!(query["result"]["content"][0]["text"]
        .as_str()
        .expect("query")
        .contains("alpha.md"));

    let read_note = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "read_note", "arguments": { "path": "alpha.md" } }
        })
        .to_string(),
    )?;
    assert!(read_note["result"]["content"][0]["text"]
        .as_str()
        .expect("read_note")
        .contains("Core design."));

    let related = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "find_related_notes", "arguments": { "path": "alpha.md" } }
        })
        .to_string(),
    )?;
    let related_text = related["result"]["content"][0]["text"]
        .as_str()
        .expect("related");
    assert!(related_text.contains("research/my note.md"));

    // 8. Mutating tools: create_note, update_note, link_unlinked_mentions, rename_note
    let created = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "create_note",
                "arguments": {
                    "path": "notes/beta.md",
                    "content": "# Beta\nAlpha mentioned once.\n\n|A|B|\n|---|---|\n|1|2|\n"
                }
            }
        })
        .to_string(),
    )?;
    assert_ne!(created["result"]["isError"], true);

    let updated = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "update_note",
                "arguments": { "path": "notes/beta.md", "append": "Alpha mentioned twice." }
            }
        })
        .to_string(),
    )?;
    assert_ne!(updated["result"]["isError"], true);

    let linked = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "link_unlinked_mentions",
                "arguments": { "target_path": "alpha.md", "source_path": "notes/beta.md" }
            }
        })
        .to_string(),
    )?;
    assert_ne!(linked["result"]["isError"], true);
    let beta_disk = fs::read_to_string(vault.root.join("notes/beta.md"))?;
    assert!(beta_disk.contains("[[alpha|Alpha]] mentioned once."));
    assert!(beta_disk.contains("[[alpha|Alpha]] mentioned twice."));

    let renamed = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": "rename_note",
                "arguments": { "old_path": "alpha.md", "new_path": "archive/alpha-core.md" }
            }
        })
        .to_string(),
    )?;
    assert_ne!(renamed["result"]["isError"], true);
    let beta_after_rename = fs::read_to_string(vault.root.join("notes/beta.md"))?;
    assert!(beta_after_rename.contains("[[alpha-core|Alpha]]"));

    // 9. Path traversal in tool call fails safely
    let traversal_tool = send_and_recv(
        &mut stdin,
        &mut reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 17,
            "method": "tools/call",
            "params": { "name": "read_note", "arguments": { "path": "..\\outside.md" } }
        })
        .to_string(),
    )?;
    assert_eq!(traversal_tool["result"]["isError"], true);

    drop(stdin);
    let status = child.wait()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn stdio_read_only_mode_and_env_var_fallback() -> std::io::Result<()> {
    let vault = TempVault::new("readonly_env")?;
    fs::write(vault.root.join("doc.md"), "# Doc\nRead only vault.\n")?;

    let mut child = Command::new(notef_mcp_bin())
        .arg("--read-only")
        .env("NOTEF_VAULT_PATH", &vault.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    for (idx, tool, args) in [
        (
            1,
            "create_note",
            json!({ "path": "x.md", "content": "# X" }),
        ),
        (
            2,
            "update_note",
            json!({ "path": "doc.md", "content": "# X" }),
        ),
        (
            3,
            "rename_note",
            json!({ "old_path": "doc.md", "new_path": "d2.md" }),
        ),
        (
            4,
            "link_unlinked_mentions",
            json!({ "target_path": "doc.md" }),
        ),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": idx,
            "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        })
        .to_string();
        stdin.write_all(req.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let resp: Value = serde_json::from_str(line.trim()).expect("json");
        assert_eq!(
            resp["result"]["isError"], true,
            "{tool} must fail in read-only"
        );
    }

    drop(stdin);
    let status = child.wait()?;
    assert!(status.success());
    assert!(!vault.root.join(".notef/index.bin").exists());
    Ok(())
}

#[test]
fn print_config_cli_outputs_valid_escaped_json_for_all_five_clients() -> std::io::Result<()> {
    let win_vault = r#"C:\Users\Alice\My "Notes"\Vault"#;

    for client in ["agy", "claude", "cursor", "windsurf", "vscode"] {
        let output = Command::new(notef_mcp_bin())
            .args([
                "print-config",
                "--client",
                client,
                "--vault",
                win_vault,
                "--read-only",
            ])
            .output()?;
        assert!(output.status.success(), "print-config failed for {client}");
        let stdout = String::from_utf8(output.stdout).expect("utf8");
        let parsed: Value = serde_json::from_str(&stdout).expect("valid JSON");
        if client == "vscode" {
            assert_eq!(parsed["servers"]["notef"]["type"], "stdio");
            assert_eq!(
                parsed["servers"]["notef"]["args"],
                json!(["--vault", win_vault, "--read-only"])
            );
        } else {
            assert_eq!(
                parsed["mcpServers"]["notef"]["args"],
                json!(["--vault", win_vault, "--read-only"])
            );
        }
    }
    Ok(())
}
