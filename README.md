[![GitHub Release](https://img.shields.io/github/v/release/m8524769/mermaid-code?style=flat-square)](https://github.com/m8524769/mermaid-code/releases) [![Downloads](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fm8524769%2Fmermaid-code%2Fstats%2Fdownloads-badge.json&style=flat-square)](https://mermaid-code.com/download) [![Mermaid](https://img.shields.io/github/package-json/dependency-version/m8524769/mermaid-code/mermaid?style=flat-square&label=mermaid)](https://github.com/mermaid-js/mermaid/releases)

English | [简体中文](README.zh-CN.md)

# Mermaid Code

A desktop Mermaid diagram editor app built on [Mermaid Live Editor](https://github.com/mermaid-js/mermaid-live-editor), enhanced with local file management and AI agent integration.

![Mermaid Code showcase](showcase.png)

## Built for AI-First Workflows

Mermaid Code is designed around AI-native diagram workflows.

**Built-in AI Agent panel** — chat with Claude Code, Codex, or Antigravity directly inside the app. Ask it to create, modify, or explain diagrams in your project folder. The agent has full access to your local files and the MCP server, so it can read your codebase, write `.mmd` files, and see the live preview — all without leaving Mermaid Code.

Other AI agents (OpenCode, Cursor, etc.) can also connect via the built-in MCP server to interact with the app, read your codebase, and write diagrams directly — no copy-pasting, no browser automation required.

```
# Example: ask your AI agent to generate a diagram from code
"Generate an architecture diagram for this module and save it to docs/architecture.mmd"
```

The built-in file watcher detects changes instantly and refreshes the preview, closing the loop between AI generation and visual feedback. This workflow is not possible with browser-based editors.

![AI workflow](ai-workflow.png)

Everything stays local — architecture diagrams, database schemas, and business flows never leave your machine. No terms of service, no data retention policies to worry about.

Download the latest installer for macOS or Windows from the [official download page](https://mermaid-code.com/download). All builds and past versions are also available on the [GitHub Releases](https://github.com/m8524769/mermaid-code/releases) page.

### Install via Homebrew (macOS)

```sh
brew tap m8524769/tap
brew install --cask mermaid-code
```

> Since the app is not signed with an Apple Developer certificate, macOS may block it on first launch.
> Go to **System Settings → Privacy & Security** and click **Open Anyway** next to the Mermaid Code entry.
> If that doesn't work, run the following command in Terminal:
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/Mermaid Code.app"
> ```

## Enhancements over Mermaid Live Editor

### AI Agent Panel

- **Built-in Claude Code, Codex, and Antigravity integration** — chat with any of them directly inside the app without switching windows
- Multi-turn conversations with session history — resume previous sessions per folder
- **Built-in MCP server** — lets AI agents interact with the app directly (see [MCP Server Integration](#mcp-server-integration))

### Desktop App (Tauri)

- Native macOS/Windows application
- Local file system access — open, edit, and save `.mmd` files directly
- "Open with" support — double-click any `.mmd` or `.mermaid` file in Finder or Explorer to open it directly in Mermaid Code
- App quit guard: prompts when unsaved changes exist on close

### File Manager Sidebar

- Open any local folder and browse its file tree or thumbnail grid view (SVG previews of all diagrams in the folder and subdirectories)
- Drag and drop `.mmd` files or folders directly onto the app window to open them
- Multi-tab editing — open multiple diagrams simultaneously
- Tab and active file restored per folder on next launch
- Auto-save with toggle (default on, 2s debounce)
- Hover actions: new file, new folder, rename, delete

### Editor

- **Double-click to jump to source** — double-click a node, edge, or message in the preview to highlight its label in the code editor
- **ASCII diagram preview & copy** — render diagrams as Unicode or pure ASCII text and copy in one click
- **Color preview swatches** — inline color chips with a click-to-edit picker for `style` / `classDef` colors
- **Vim mode** — toggle with the VIM ON/OFF button in the status bar

### Config Tab

- **Visual form** — set theme, layout, and font family without editing JSON directly
- **Pin to code** — inserts the current config as a YAML frontmatter block at the top of the diagram code; re-clicking replaces the existing block

### Diagram Icons

- **Bundled Iconify icon packs** — [SVG Logos](https://icon-sets.iconify.design/logos) and [Font Awesome 7](https://icon-sets.iconify.design/fa7-solid) are registered out of the box and render **offline** with no CDN fetch; use them in flowchart icon shapes via the `logos:`, `fas:`/`far:`/`fab:` prefixes

---

## MCP Server Integration

Mermaid Code includes a built-in [MCP](https://modelcontextprotocol.io) server that lets AI agents interact with the app directly.

**Enable the MCP server:**
Open Mermaid Code → click the menu icon → toggle **MCP Server** on. The server starts on `http://localhost:37079/mcp`. (No need to install Node.js or Python environment on your machine)

**Configure your MCP client** (e.g. Antigravity, Cursor, or any standard HTTP MCP client):

```json
{
  "mcpServers": {
    "mermaid-code-mcp": {
      "type": "http",
      "url": "http://localhost:37079/mcp"
    }
  }
}
```

For Claude Code:

```sh
claude mcp add --transport http --scope user mermaid-code-mcp http://localhost:37079/mcp
```

**Available tools:**

| Tool              | Description                                                                                                         |
| ----------------- | ------------------------------------------------------------------------------------------------------------------- |
| `list_diagrams`   | Get the opened folder, list of `.mmd` files, and the active tab. Call this first to understand the current context. |
| `preview_diagram` | Preview Mermaid diagram in the Draft tab (replaces existing Draft content).                                         |
| `search_icons`    | Search available icons by concept (e.g. "kubernetes", "aws s3") to get the exact names to use in your diagrams.     |

**Example — modifying an existing diagram:**

```
"Add an error handling branch to the current diagram"
→ Agent calls list_diagrams to get the active file path
→ Agent reads the file content directly from the filesystem
→ Agent writes the modified diagram back to the file
→ Mermaid Code detects the change and refreshes the preview automatically
```

**Example — previewing without saving:**

```
"Preview a flowchart showing the user registration flow"
→ Agent generates Mermaid code and calls preview_diagram
→ The diagram appears instantly in Mermaid Code's Draft tab
```

**Example — adding icons to a diagram:**

```
"Add icons to the services in this architecture diagram"
→ Agent calls search_icons with concepts like "postgres", "redis", "nginx"
→ search_icons returns exact names (e.g. logos:postgresql, logos:redis)
→ Agent writes those names into the diagram and refreshes the preview
```

> If your prompt triggers tools from other MCP servers (such as Figma MCP), that is expected — Mermaid Code MCP does not enforce its use. If you encounter tool conflicts, try phrasing your prompt as "Generate the mmd diagram within Mermaid Code app".

---

## Development

### Prerequisites

- [Node.js](https://nodejs.org/en/) — version specified in [`.node-version`](.node-version) (see `engines.node` in [`package.json`](package.json))
- [pnpm](https://pnpm.io/installation) — version specified in `packageManager` in [`package.json`](package.json)
- [Rust](https://rustup.rs/) and [Tauri system prerequisites](https://v2.tauri.app/start/prerequisites/)
- [Bun](https://bun.sh/) — required to build the bundled MCP server sidecar

### Run & Build

```sh
pnpm install
pnpm build:mcp   # required once before running or building Tauri
pnpm tauri:dev
```

To build the desktop installer (including the MCP server sidecar):

```sh
pnpm tauri:build:full
```

---

## Troubleshooting

### App freezes or crashes

If the app becomes unresponsive or crashes, it may be caused by a diagram or config that causes mermaid to hang during rendering.

**Workaround:** Move the suspected `.mmd` file(s) to a different folder outside the opened directory, then relaunch the app. Once the app is responsive again, move the files back and identify the problematic diagram or config.

---

## Star History

<a href="https://www.star-history.com/?repos=m8524769%2Fmermaid-code&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=m8524769/mermaid-code&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=m8524769/mermaid-code&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=m8524769/mermaid-code&type=date&legend=top-left" />
 </picture>
</a>

---

## Original Project

Fork of [mermaid-live-editor](https://github.com/mermaid-js/mermaid-live-editor).
Web-only version: [mermaid.live](https://mermaid.live)
