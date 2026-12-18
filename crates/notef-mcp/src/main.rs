#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! CLI entrypoint for `notef-mcp`.
//!
//! Supports:
//! - `notef-mcp --vault <PATH> [--read-only]` (or `NOTEF_VAULT_PATH`)
//! - `notef-mcp print-config --client <agy|claude|cursor|windsurf|vscode> [--vault <PATH>] [--read-only]`

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use notef_mcp::protocol::{build_client_config_json, McpClient};
use notef_mcp::server::run_stdio_server;
use notef_mcp::tools::VaultEngine;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run_cli(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("notef-mcp error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return Ok(());
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("notef-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("print-config") {
        return handle_print_config(&args[1..]);
    }

    let (vault_opt, read_only) = parse_common_flags(args, false)?;
    let vault_path = resolve_vault_path(vault_opt)?;

    let mut engine = VaultEngine::open(&vault_path, read_only)?;
    eprintln!(
        "notef-mcp listening on stdio (vault: {}, read_only: {})",
        engine.vault_root().display(),
        engine.is_read_only()
    );
    run_stdio_server(&mut engine).map_err(|err| format!("stdio transport error: {err}"))
}

fn handle_print_config(args: &[String]) -> Result<(), String> {
    let mut client: Option<McpClient> = None;
    let mut vault: Option<String> = None;
    let mut read_only = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--read-only" {
            read_only = true;
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--client=") {
            client = Some(val.parse()?);
            i += 1;
        } else if arg == "--client" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "--client requires a value".to_string())?;
            client = Some(val.parse()?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--vault=") {
            vault = Some(val.to_string());
            i += 1;
        } else if arg == "--vault" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "--vault requires a path".to_string())?;
            vault = Some(val.clone());
            i += 2;
        } else {
            return Err(format!("unexpected argument `{arg}` for print-config"));
        }
    }

    let client = client.ok_or_else(|| {
        "print-config requires `--client <agy|claude|cursor|windsurf|vscode>`".to_string()
    })?;
    let vault_str = vault
        .or_else(|| env::var("NOTEF_VAULT_PATH").ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "<PATH_TO_YOUR_VAULT>".to_string());

    let bin_path = env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "notef-mcp".to_string());

    println!(
        "{}",
        build_client_config_json(client, &bin_path, &vault_str, read_only)
    );
    Ok(())
}

fn parse_common_flags(
    args: &[String],
    allow_client: bool,
) -> Result<(Option<String>, bool), String> {
    let mut vault: Option<String> = None;
    let mut read_only = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--read-only" {
            read_only = true;
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--vault=") {
            vault = Some(val.to_string());
            i += 1;
        } else if arg == "--vault" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "--vault requires a path".to_string())?;
            vault = Some(val.clone());
            i += 2;
        } else if allow_client && (arg == "--client" || arg.starts_with("--client=")) {
            i += if arg == "--client" { 2 } else { 1 };
        } else {
            return Err(format!("unknown argument `{arg}`"));
        }
    }

    Ok((vault, read_only))
}

fn resolve_vault_path(cli_vault: Option<String>) -> Result<PathBuf, String> {
    let raw = cli_vault
        .or_else(|| env::var("NOTEF_VAULT_PATH").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "missing vault path: pass `--vault <PATH>` or set `NOTEF_VAULT_PATH`".to_string()
        })?;
    Ok(PathBuf::from(raw))
}

fn print_usage() {
    println!(
        "notef-mcp - Pure-Rust synchronous stdio MCP server for NoteF vaults\n\n\
         USAGE:\n\
           notef-mcp --vault <PATH> [--read-only]\n\
           notef-mcp print-config --client <agy|claude|cursor|windsurf|vscode> [--vault <PATH>] [--read-only]\n\n\
         ENV:\n\
           NOTEF_VAULT_PATH    Fallback vault path when --vault is omitted\n\n\
         FLAGS:\n\
           --vault <PATH>      Path to the NoteF Markdown vault directory\n\
           --read-only         Disable mutating tools and prevent writing .notef/index.bin\n\
           -h, --help          Print help information\n\
           -V, --version       Print version information"
    );
}
