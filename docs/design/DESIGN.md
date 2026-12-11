# NoteF Design System (`DESIGN.md`)

## 1. Brand & Aesthetic Philosophy
**NoteF** is an ultra-fast, local-first, pure-Rust desktop knowledge workspace and Markdown vault.
The visual language is **Precision Obsidian IDE**: crisp, dark-first, zero-bloat, keyboard-centric, and engineered to feel instantaneous (sub-millisecond search & zero layout jank).

- **Tone**: Focused, architectural, high-legibility, tactile hairline separation (no mushy drop shadows or decorative glass blur).
- **Density**: Compact, information-rich sidebars paired with generous breathing room inside the active Markdown canvas.
- **Speed Cues**: Live micro-telemetry in the status bar (`0.4ms index`, `UTF-8`, `LF`, word/link counts), crisp 1px focus outlines, monospace paths and tags.

## 2. Color Palette (Dark Mode Primary)
| Token | Hex | Usage |
| :--- | :--- | :--- |
| `bg.canvas` | `#0B0D12` | Main editor canvas & graph background |
| `bg.panel` | `#11141B` | Left vault explorer & right backlinks/outline panels |
| `bg.elevated` | `#181C26` | Command palette, hover cards, active tab pill, menus |
| `bg.hover` | `#1F2533` | Tree row hover, toolbar icon hover |
| `border.hairline` | `#242A38` | 1px pane dividers, card borders, input outlines |
| `border.focus` | `#6366F1` | Active pane/input focus ring |
| `text.primary` | `#E6EAF2` | Primary prose, headings, active file names |
| `text.secondary` | `#94A3B8` | Folder names, secondary metadata, outline items |
| `text.muted` | `#64748B` | Line numbers, timestamps, subtle shortcut hints |
| `accent.primary` | `#6366F1` | Primary CTA, active tab indicator, selected graph node |
| `accent.link` | `#38BDF8` | `[[Wikilink]]` highlights, clickable backlinks |
| `accent.tag` | `#34D399` | `#tag` pills and indexed status dot |
| `accent.warn` | `#F59E0B` | Unresolved `[[broken-link]]` or unsaved indicator |
| `accent.error` | `#F87171` | Validation errors, destructive actions |

## 3. Typography
- **UI & Prose Font**: `Inter` (fallback: `Segoe UI`, `system-ui`, `sans-serif`)
  - Note H1: `28px` / `700` / `-0.025em` tracking
  - Note H2: `20px` / `600` / `-0.015em` tracking
  - Note Body: `15px` / `400` / `1.65` line-height (max readable measure `72ch`)
  - Sidebar / Chrome: `13px` / `500` / `1.4` line-height
- **Monospace / Code / Metadata Font**: `JetBrains Mono` (fallback: `Cascadia Code`, `monospace`)
  - Inline code, YAML frontmatter keys, `[[wikilinks]]`, `#tags`, keyboard shortcut badges (`Ctrl+K`), status bar metrics: `12px` / `400–500`

## 4. Layout & Spacing Tokens
- **Grid unit**: `4px` base (`xs=4px`, `sm=8px`, `md=12px`, `lg=16px`, `xl=24px`)
- **Corner Radius**:
  - Buttons, tree rows, badges: `4px` (`ROUND_FOUR`)
  - Command palette modal, preview cards: `8px` (`ROUND_EIGHT`)
  - Tag pills: `9999px`
- **Desktop Workspace Proportions**:
  - Left Activity/Icon Rail: `44px`
  - Left Vault Explorer Sidebar: `240px–280px` collapsible
  - Center Editor Pane: Flexible (`min-width: 480px`) with `36px` tab strip + `24px` bottom status bar
  - Right Backlinks & Outline Panel: `260px–300px` collapsible

## 5. Component Specifications
- **Vault File Tree**: Compact `26px` row height, subtle folder chevron, mono file count badge, active note highlighted with `#181C26` fill + `2px` `#6366F1` left accent bar.
- **Markdown Editor**: Live hybrid markdown styling (`#` heading markers dimmed in `text.muted`, `[[wikilinks]]` rendered as `#38BDF8` underlined chips, YAML frontmatter rendered in a clean collapsible `#11141B` property strip).
- **Command Palette (`Ctrl+K`)**: Centered `640px` modal, `#181C26` surface, `1px solid #242A38` + `#6366F1` top focus border, fuzzy-highlighted match characters, right-aligned shortcut keys (`Enter`, `Ctrl+Enter` new pane, `Esc`).
- **Knowledge Graph View**: Pure dark `#0B0D12` canvas, thin `#242A38` directed edges, `#38BDF8`/`#6366F1` glowing node circles sized by backlink degree, floating compact filter drawer on top-right.
