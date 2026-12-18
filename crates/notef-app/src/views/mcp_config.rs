//! In-app Multi-Agent MCP Setup modal (`Antigravity (agy)`, `Claude Desktop`, `Cursor`, `Windsurf`, `VS Code`).
//!
//! Generates escaped JSON snippets and CLI launch commands without modifying global agent
//! configuration files on disk.

use std::fmt::Write as _;
use std::path::Path;

use egui::{
    Align, Color32, Context, CursorIcon, FontFamily, FontId, Frame, Id, Key, Layout, Margin, Modal,
    Modifiers, RichText, ScrollArea, Stroke, TextEdit, Ui,
};

use crate::theme::{
    ACCENT_LINK, ACCENT_PRIMARY, ACCENT_TAG, BG_CANVAS, BG_ELEVATED, BG_PANEL, BORDER_FOCUS,
    BORDER_HAIRLINE, FONT_CHROME_SIZE, FONT_H2_SIZE, FONT_MONO_SIZE, RADIUS_EIGHT, RADIUS_FOUR,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

/// Supported MCP client targets in the Setup modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpClient {
    /// Antigravity (`agy`).
    #[default]
    Antigravity,
    /// Claude Desktop.
    ClaudeDesktop,
    /// Cursor IDE.
    Cursor,
    /// Windsurf IDE.
    Windsurf,
    /// Visual Studio Code.
    VsCode,
}

impl McpClient {
    /// Returns all supported MCP client tabs in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::Antigravity,
            Self::ClaudeDesktop,
            Self::Cursor,
            Self::Windsurf,
            Self::VsCode,
        ]
    }

    /// Human-readable tab label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity (agy)",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Cursor => "Cursor",
            Self::Windsurf => "Windsurf",
            Self::VsCode => "VS Code",
        }
    }

    /// Informational target config path hint (never written automatically).
    #[must_use]
    pub const fn config_location_hint(self) -> &'static str {
        match self {
            Self::Antigravity => "~/.gemini/antigravity/mcp_config.json",
            Self::ClaudeDesktop => {
                if cfg!(windows) {
                    "%APPDATA%\\Claude\\claude_desktop_config.json"
                } else if cfg!(target_os = "macos") {
                    "~/Library/Application Support/Claude/claude_desktop_config.json"
                } else {
                    "~/.config/Claude/claude_desktop_config.json"
                }
            }
            Self::Cursor => "~/.cursor/mcp.json",
            Self::Windsurf => "~/.codeium/windsurf/mcp_config.json",
            Self::VsCode => ".vscode/mcp.json",
        }
    }

    /// Default filename suggested in the `Save Snippet...` file dialog.
    #[must_use]
    pub const fn default_snippet_filename(self) -> &'static str {
        match self {
            Self::Antigravity => "notef-mcp-agy.json",
            Self::ClaudeDesktop => "claude_desktop_config.json",
            Self::Cursor => "cursor-mcp.json",
            Self::Windsurf => "windsurf-mcp_config.json",
            Self::VsCode => "vscode-mcp.json",
        }
    }
}

/// UI state for the Multi-Agent MCP Setup modal.
#[derive(Debug, Clone, Default)]
pub struct McpConfigState {
    /// Whether the modal is currently open.
    pub is_open: bool,
    /// Active MCP client tab.
    pub client: McpClient,
    /// Path to `notef-mcp` binary.
    pub binary_path: String,
    /// Vault directory passed via `--vault`.
    pub vault_path: String,
    /// Whether to append `--read-only`.
    pub read_only: bool,
    /// Ephemeral feedback message shown inside the modal after Copy / Save actions.
    pub status_message: Option<String>,
}

impl McpConfigState {
    /// Opens the modal, auto-detecting `notef-mcp` if unset and pre-filling `active_vault_root`.
    pub fn open(&mut self, active_vault_root: Option<&Path>) {
        self.is_open = true;
        if self.binary_path.trim().is_empty() {
            self.binary_path = detect_notef_mcp_binary();
        }
        if let Some(root) = active_vault_root {
            self.vault_path = root.display().to_string();
        }
        self.status_message = None;
    }
}

/// Detects `notef-mcp(.exe)` next to `current_exe()` or on `PATH`.
#[must_use]
pub fn detect_notef_mcp_binary() -> String {
    let exe_name = if cfg!(windows) {
        "notef-mcp.exe"
    } else {
        "notef-mcp"
    };

    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return sibling.display().to_string();
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return candidate.display().to_string();
            }
        }
    }

    exe_name.to_string()
}

/// Escapes a string for safe embedding inside a JSON string literal (without outer quotes).
#[must_use]
pub fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Builds a pretty-printed MCP configuration JSON snippet for `client`.
#[must_use]
pub fn build_client_config_json(
    client: McpClient,
    binary_path: &str,
    vault_path: &str,
    read_only: bool,
) -> String {
    let bin = if binary_path.trim().is_empty() {
        if cfg!(windows) {
            "notef-mcp.exe"
        } else {
            "notef-mcp"
        }
    } else {
        binary_path.trim()
    };
    let vault = if vault_path.trim().is_empty() {
        "<PATH_TO_YOUR_VAULT>"
    } else {
        vault_path.trim()
    };

    let escaped_bin = json_escape(bin);
    let escaped_vault = json_escape(vault);
    let ro_entry = if read_only {
        ",\n          \"--read-only\""
    } else {
        ""
    };

    match client {
        McpClient::VsCode => format!(
            "{{\n\
              \"servers\": {{\n\
                \"notef\": {{\n\
                  \"type\": \"stdio\",\n\
                  \"command\": \"{escaped_bin}\",\n\
                  \"args\": [\n\
                    \"--vault\",\n\
                    \"{escaped_vault}\"{ro_entry}\n\
                  ]\n\
                }}\n\
              }}\n\
            }}"
        ),
        McpClient::Antigravity
        | McpClient::ClaudeDesktop
        | McpClient::Cursor
        | McpClient::Windsurf => {
            format!(
                "{{\n\
                  \"mcpServers\": {{\n\
                    \"notef\": {{\n\
                      \"command\": \"{escaped_bin}\",\n\
                      \"args\": [\n\
                        \"--vault\",\n\
                        \"{escaped_vault}\"{ro_entry}\n\
                      ]\n\
                    }}\n\
                  }}\n\
                }}"
            )
        }
    }
}

/// Builds a copy-ready stdio CLI command string for launching `notef-mcp`.
#[must_use]
pub fn build_cli_command(binary_path: &str, vault_path: &str, read_only: bool) -> String {
    let bin = if binary_path.trim().is_empty() {
        if cfg!(windows) {
            "notef-mcp.exe"
        } else {
            "notef-mcp"
        }
    } else {
        binary_path.trim()
    };
    let vault = if vault_path.trim().is_empty() {
        "<PATH_TO_YOUR_VAULT>"
    } else {
        vault_path.trim()
    };

    let mut cmd = format!("{} --vault {}", quote_cli_arg(bin), quote_cli_arg(vault));
    if read_only {
        cmd.push_str(" --read-only");
    }
    cmd
}

fn quote_cli_arg(arg: &str) -> String {
    if arg.contains(' ') || arg.contains('\t') || arg.contains('"') {
        let escaped = arg.replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        arg.to_string()
    }
}

/// Renders the Multi-Agent MCP Setup modal dialog when `state.is_open` is `true`.
pub fn render_mcp_config_modal(ctx: &Context, state: &mut McpConfigState) {
    if !state.is_open {
        return;
    }

    let cancel = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    if cancel {
        state.is_open = false;
        return;
    }

    let modal = Modal::new(Id::unique("notef_mcp_config_modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(0x0B, 0x0D, 0x12, 192))
        .frame(
            Frame::new()
                .fill(BG_ELEVATED)
                .stroke(Stroke::new(1.0, BORDER_FOCUS))
                .corner_radius(RADIUS_EIGHT)
                .inner_margin(Margin::same(SPACE_LG as i8)),
        )
        .show(ctx, |ui| {
            let max_w = (ctx.content_rect().width() - 48.0).clamp(440.0, 680.0);
            ui.set_width(max_w);

            // Header
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("MCP Server Setup")
                        .font(FontId::new(FONT_H2_SIZE, FontFamily::Proportional))
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new("stdio JSON-RPC 2.0")
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(ACCENT_TAG),
                    );
                });
            });
            ui.add_space(SPACE_XS);
            ui.label(
                RichText::new(
                    "Connect AI agents to this vault locally. NoteF never modifies your global agent configs on disk.",
                )
                .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                .color(TEXT_SECONDARY),
            );

            ui.add_space(SPACE_MD);

            // Client Tabs
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_XS;
                for &client in McpClient::all() {
                    let active = state.client == client;
                    let fill = if active {
                        Color32::from_rgba_unmultiplied(0x63, 0x66, 0xF1, 48)
                    } else {
                        BG_PANEL
                    };
                    let stroke = if active {
                        Stroke::new(1.0, BORDER_FOCUS)
                    } else {
                        Stroke::new(1.0, BORDER_HAIRLINE)
                    };
                    let fg = if active {
                        Color32::from_rgb(0xC0, 0xC1, 0xFF)
                    } else {
                        TEXT_SECONDARY
                    };
                    let resp = ui.add(
                        egui::Button::new(
                            RichText::new(client.label())
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(fg),
                        )
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(RADIUS_FOUR),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        state.client = client;
                        state.status_message = None;
                    }
                }
            });

            ui.add_space(SPACE_MD);

            // Binary & Vault path inputs
            render_labeled_path_row(
                ui,
                "Binary:",
                &mut state.binary_path,
                "path/to/notef-mcp",
                Some("Detect"),
                detect_notef_mcp_binary,
            );
            ui.add_space(SPACE_XS);
            render_labeled_path_row(
                ui,
                "Vault:",
                &mut state.vault_path,
                "path/to/your/vault",
                None::<&str>,
                String::new,
            );
            ui.add_space(SPACE_SM);

            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut state.read_only,
                    RichText::new("Read-only mode (--read-only)")
                        .font(FontId::new(FONT_CHROME_SIZE, FontFamily::Proportional))
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Target file: {}",
                            state.client.config_location_hint()
                        ))
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(TEXT_MUTED),
                    );
                });
            });

            ui.add_space(SPACE_SM);

            // JSON Config Preview
            let mut json_preview = build_client_config_json(
                state.client,
                &state.binary_path,
                &state.vault_path,
                state.read_only,
            );
            Frame::new()
                .fill(BG_CANVAS)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_FOUR)
                .inner_margin(Margin::same(SPACE_SM as i8))
                .show(ui, |ui| {
                    ScrollArea::both()
                        .id_salt("notef_mcp_json_preview_scroll")
                        .max_height(190.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                TextEdit::multiline(&mut json_preview)
                                    .desired_width(ui.available_width())
                                    .frame(Frame::NONE)
                                    .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                    .interactive(false),
                            );
                        });
                });

            ui.add_space(SPACE_SM);

            // CLI Command Preview
            let cli_cmd = build_cli_command(&state.binary_path, &state.vault_path, state.read_only);
            Frame::new()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                .corner_radius(RADIUS_FOUR)
                .inner_margin(Margin::symmetric(SPACE_SM as i8, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("CLI:")
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(&cli_cmd)
                                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                                .color(ACCENT_LINK),
                        );
                    });
                });

            if let Some(msg) = &state.status_message {
                ui.add_space(SPACE_XS);
                ui.label(
                    RichText::new(msg)
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(ACCENT_TAG),
                );
            }

            ui.add_space(SPACE_MD);

            // Action Buttons
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Copy JSON")
                                .strong()
                                .color(TEXT_PRIMARY),
                        )
                        .fill(ACCENT_PRIMARY)
                        .stroke(Stroke::new(1.0, BORDER_FOCUS))
                        .corner_radius(RADIUS_FOUR),
                    )
                    .clicked()
                {
                    ctx.copy_text(json_preview.clone());
                    state.status_message = Some(format!(
                        "Copied {} JSON config to clipboard.",
                        state.client.label()
                    ));
                }

                if ui
                    .add(
                        egui::Button::new("Copy CLI Command")
                            .fill(BG_PANEL)
                            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                            .corner_radius(RADIUS_FOUR),
                    )
                    .clicked()
                {
                    ctx.copy_text(cli_cmd);
                    state.status_message = Some("Copied CLI command to clipboard.".to_string());
                }

                if ui
                    .add(
                        egui::Button::new("Save Snippet...")
                            .fill(BG_PANEL)
                            .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                            .corner_radius(RADIUS_FOUR),
                    )
                    .clicked()
                {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_title("Save MCP Config Snippet")
                        .set_file_name(state.client.default_snippet_filename())
                        .add_filter("JSON", &["json"])
                        .save_file()
                    {
                        match std::fs::write(&dest, json_preview.as_bytes()) {
                            Ok(()) => {
                                state.status_message =
                                    Some(format!("Saved snippet to {}", dest.display()));
                            }
                            Err(err) => {
                                state.status_message =
                                    Some(format!("Failed to save snippet: {err}"));
                            }
                        }
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Close")
                                .fill(BG_PANEL)
                                .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                                .corner_radius(RADIUS_FOUR),
                        )
                        .clicked()
                    {
                        state.is_open = false;
                    }
                });
            });
        });

    if modal.backdrop_response.clicked() {
        state.is_open = false;
    }
}

fn render_labeled_path_row<F>(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    button_label: Option<&str>,
    on_click: F,
) where
    F: FnOnce() -> String,
{
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(56.0, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(label)
                        .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                        .color(TEXT_SECONDARY),
                );
            },
        );
        let btn_reserve = if button_label.is_some() { 72.0 } else { 0.0 };
        let input_w = (ui.available_width() - btn_reserve).max(140.0);
        ui.add(
            TextEdit::singleline(value)
                .desired_width(input_w)
                .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                .hint_text(hint),
        );
        if let Some(btn_text) = button_label {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(btn_text)
                            .font(FontId::new(FONT_MONO_SIZE, FontFamily::Monospace))
                            .color(TEXT_PRIMARY),
                    )
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0, BORDER_HAIRLINE))
                    .corner_radius(RADIUS_FOUR),
                )
                .clicked()
            {
                *value = on_click();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_escape_handles_windows_backslashes_quotes_and_control_chars() {
        let raw = "C:\\Users\\Alice\\My \"Vault\"\n\t\x08";
        let escaped = json_escape(raw);
        assert_eq!(escaped, r#"C:\\Users\\Alice\\My \"Vault\"\n\t\b"#);
    }

    #[test]
    fn build_client_config_json_formats_all_five_clients_and_read_only_flag() {
        let bin = r#"C:\Program Files\NoteF\notef-mcp.exe"#;
        let vault = r#"C:\Users\Alice\Knowledge "Vault""#;

        for &client in McpClient::all() {
            let json_rw = build_client_config_json(client, bin, vault, false);
            assert!(json_rw.contains(r#"C:\\Program Files\\NoteF\\notef-mcp.exe"#));
            assert!(json_rw.contains(r#"C:\\Users\\Alice\\Knowledge \"Vault\""#));
            assert!(!json_rw.contains("--read-only"));

            let json_ro = build_client_config_json(client, bin, vault, true);
            assert!(json_ro.contains("\"--read-only\""));

            if client == McpClient::VsCode {
                assert!(json_ro.contains("\"servers\": {"));
                assert!(json_ro.contains("\"type\": \"stdio\""));
            } else {
                assert!(json_ro.contains("\"mcpServers\": {"));
                assert!(!json_ro.contains("\"type\": \"stdio\""));
            }
        }
    }

    #[test]
    fn build_cli_command_and_state_open_prefill_vault() {
        let mut state = McpConfigState::default();
        let vault = Path::new(r"C:\Vaults\Work");
        state.open(Some(vault));
        assert!(state.is_open);
        assert_eq!(state.vault_path, vault.display().to_string());
        assert!(!state.binary_path.is_empty());

        let cmd = build_cli_command(r"C:\bin\notef mcp.exe", r"C:\Vaults\My Notes", true);
        assert_eq!(
            cmd,
            r#""C:\bin\notef mcp.exe" --vault "C:\Vaults\My Notes" --read-only"#
        );
    }
}
