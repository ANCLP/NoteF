# NoteF MCP Server (`notef-mcp`)

`notef-mcp` is a pure-Rust, zero-async synchronous **Model Context Protocol (MCP)** server over line-delimited JSON-RPC 2.0 (`stdin`/`stdout`). It exposes a local NoteF Markdown vault to AI coding and knowledge agents while keeping all diagnostics on `stderr` and strictly sandboxing all paths to the configured vault root.

## Build & Run

```powershell
# Build release binary
cargo build --release -p notef-mcp

# Run against a vault (read-write)
notef-mcp --vault "C:\path\to\your\vault"

# Run in read-only mode (blocks all mutations and never writes .notef/index.bin)
notef-mcp --vault "C:\path\to\your\vault" --read-only

# Or supply the vault path via environment variable
$env:NOTEF_VAULT_PATH = "C:\path\to\your\vault"
notef-mcp --read-only
```

### Generate Client Config Snippets (`print-config`)

```powershell
notef-mcp print-config --client agy --vault "C:\path\to\your\vault"
notef-mcp print-config --client claude --vault "C:\path\to\your\vault" --read-only
notef-mcp print-config --client cursor --vault "C:\path\to\your\vault"
notef-mcp print-config --client windsurf --vault "C:\path\to\your\vault"
notef-mcp print-config --client vscode --vault "C:\path\to\your\vault"
```

You can also open the **MCP Server Setup** modal directly inside the NoteF desktop app via the icon rail or the editor toolbar `MCP` button to copy JSON snippets, copy CLI commands, or save a config file snippet without touching any global agent config files on disk.

## Security & Sandbox Model

- **Vault-root path sandboxing**: Every note path in tool arguments and `notef://note/<rel_path>` resource URIs (including percent-encoded paths) is normalized via `notef_core::normalize_rel_path` and rejects `.` / `..` traversal segments, absolute paths, drive prefixes (`:`), control/invalid characters (`<>:"|?*`), `.notef`, dot-prefixed hidden entries, and symlink escapes outside the canonicalized vault root.
- **`--read-only` enforcement**: Rejects `create_note`, `update_note`, `rename_note`, and `link_unlinked_mentions` before touching disk, and never writes `.notef/index.bin`.
- **Atomic writes**: Mutating tools write to `.notef.mcp.tmp.<pid>.<seq>` and atomically rename into place so `notef-app`'s `VaultWatcher` never observes partial writes.

## Tools (9)

| Tool | Mode | Description |
| --- | --- | --- |
| `vault_overview` | Read | Vault summary statistics, folder list, top `#tags`, total backlinks, and recent notes. |
| `search_notes` | Read | Full-text & fuzzy search (`mode`: `all` \| `notes` \| `headings` \| `tags`, `limit`). Hydrates uncached note bodies on demand. |
| `query_notes` | Read | Evaluate native `notef-query` expressions (`tag:`, `folder:`, `prop:`, `links-to:`, `linked-from:`, `SORT`, `LIMIT`, `VIEW`). |
| `read_note` | Read | Read full UTF-8 note content, headings, tags, aliases, frontmatter properties, outgoing links, and backlinks. |
| `find_related_notes` | Read | Inspect outgoing links, incoming backlinks, shared-tag neighbors, and unlinked prose mentions. |
| `create_note` | Write | Create a new Markdown note atomically (`overwrite` optional, auto-formats GFM tables by default). |
| `update_note` | Write | Replace (`content`) or append (`append`) a note atomically, auto-formatting GFM tables by default. |
| `rename_note` | Write | Rename/move a note (including case-only renames) and optionally rewrite incoming `[[wikilinks]]` / `![[embeds]]`. |
| `link_unlinked_mentions` | Write | Safely convert unlinked prose mentions of a target note into `[[wikilinks]]` across the vault (`dry_run` supported). |

## Resources

- `notef://vault/overview` (`application/json`) — Live vault overview JSON.
- `notef://note/<rel_path>` (`text/markdown`) — UTF-8 Markdown content of any indexed vault note (percent-encoded).

## Prompts

- `write_meaningful_note` (`topic` required, `folder` optional, `tags` optional)
- `synthesize_research_table` (`topic` required, `columns` optional)

## Client Config Examples

### Antigravity (`agy`), Claude Desktop, Cursor, Windsurf (`mcpServers`)

```json
{
  "mcpServers": {
    "notef": {
      "command": "C:\\path\\to\\notef-mcp.exe",
      "args": [
        "--vault",
        "C:\\path\\to\\your\\vault"
      ]
    }
  }
}
```

### VS Code (`servers` with `"type": "stdio"`)

```json
{
  "servers": {
    "notef": {
      "type": "stdio",
      "command": "C:\\path\\to\\notef-mcp.exe",
      "args": [
        "--vault",
        "C:\\path\\to\\your\\vault"
      ]
    }
  }
}
```
