[![GitHub Release](https://img.shields.io/github/v/release/m8524769/mermaid-code?style=flat-square)](https://github.com/m8524769/mermaid-code/releases) [![Downloads](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fm8524769%2Fmermaid-code%2Fstats%2Fdownloads-badge.json&style=flat-square)](https://mermaid-code.com/download) [![Mermaid](https://img.shields.io/github/package-json/dependency-version/m8524769/mermaid-code/mermaid?style=flat-square&label=mermaid)](https://github.com/mermaid-js/mermaid/releases)

[English](README.md) | 简体中文

# Mermaid Code

一款基于 [Mermaid Live Editor](https://github.com/mermaid-js/mermaid-live-editor) 的桌面端 Mermaid 图表编辑器，支持本地文件管理与 AI 协作。

![Mermaid Code showcase](showcase.zh-CN.png)

## 为 AI-First 工作流而打造

Mermaid Code 可与本地 AI Agent（如 Claude Code、Codex、Antigravity 等）无缝协作：图表以纯文本 .mmd 文件的形式存于本地，AI Agent 可直接读取您的代码库，生成并写入图表文件 —— 无需任何复制粘贴，也无需繁琐的浏览器导入导出流程。

```
# 示例：让 AI Agent 根据代码库生成图表
“请根据当前项目生成一张架构图，并保存到 docs/architecture.mmd”
```

Mermaid Code 启动后会实时检测文件内容变更并自动刷新图表，从而打通 AI 生成与视觉反馈之间的闭环，而这是纯网页编辑器中无法实现的。

![AI workflow](ai-workflow.zh-CN.png)

Mermaid Code 额外还内置了轻量化的 AI 对话窗口，可让您在应用内直接与 Claude Code、Codex 或 Antigravity 进行交互协作；而对于其他未在应用内集成的 AI Agent，同样可以通过 Mermaid Code 内置的 MCP 服务器与其进行对接。

所有数据均存于本地 —— 架构图、数据库 schemas、业务流程图等，无需担心任何服务条款或数据保留政策。

请从[官方下载页](https://mermaid-code.com/download)下载适用于 macOS 或 Windows 的最新安装包，所有构建产物及历史版本也可在 [GitHub Releases](https://github.com/m8524769/mermaid-code/releases) 页面获取。

### 通过 Homebrew 安装（macOS）

```sh
brew tap m8524769/tap
brew install --cask mermaid-code
```

> 由于该应用未经 Apple Developer 证书签名，macOS 可能在首次启动时加以阻止。
> 请前往 **系统设置 → 隐私与安全性**，然后点击 Mermaid Code 旁的 **Open Anyway**。
> 若该方法无效，请在终端中执行以下命令：
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/Mermaid Code.app"
> ```

## 基于 Mermaid Live Editor 的增强

### 跨平台桌面应用

- 原生 macOS / Windows 桌面应用体验
- 本地文件系统访问 —— 可直接打开、编辑和保存 `.mmd` 文件
- 支持“打开方式” —— 在访达或资源管理器中双击任意 `.mmd` 或 `.mermaid` 文件，即可在 Mermaid Code 中打开
- 退出保护 —— 关闭应用时若有未保存的更改，会弹出相应提示
- 内置 AI Agent 对话侧边栏 —— 可在应用内直接与本地 Claude Code / Codex / Antigravity CLI 进行交互
- 内置 MCP 服务器 —— 使你的 AI Agent 直接与 Mermaid Code 进行交互（详见 [MCP 服务器集成](#mcp-服务器集成)）

### 文件管理器

- 可打开任意本地文件夹，并以文件树或缩略图网格视图浏览其内容（展示当前文件夹及子目录下所有图表的 SVG 预览）
- 支持将 `.mmd` 文件或文件夹直接拖拽到应用窗口以打开
- 多标签编辑 —— 同时打开多个图表并快速切换
- 当前文件夹和标签页将在下次启动时自动恢复
- 自动保存（默认开启，每间隔 2 秒）
- 文件操作：新建文件/文件夹、重命名、删除

### 代码编辑器

- 双击定位源码 —— 在预览中双击节点、连线或消息，直接定位并选中代码编辑器中对应的文本
- ASCII 图预览与复制 —— 一键将图表渲染为 Unicode 或纯 ASCII 字符图并复制
- 颜色预览色块 —— 为 `style` / `classDef` 中的颜色显示行内色块，点击即可取色编辑
- Vim 模式 —— 可通过状态栏中的 VIM ON/OFF 切换

### 配置面板

- 可视化配置 —— 通过表单设置主题、布局和字体，无需编辑 JSON
- Pin to code —— 将当前配置以 YAML 的形式插入到图表代码中以固定样式

### 内置图标包

- 内置常用 Iconify 图标包 —— 开箱注册 [SVG Logos](https://icon-sets.iconify.design/logos) 与 [Font Awesome 7](https://icon-sets.iconify.design/fa7-solid)，离线渲染、无需从 CDN 拉取；在 flowchart 的 icon shape 中通过 `logos:`、`fas:`/`far:`/`fab:` 前缀使用

---

## MCP 服务器集成

Mermaid Code 内置了一个完整的 [MCP](https://modelcontextprotocol.io) 服务器，这意味着 AI Agent 可直接与 Mermaid Code 进行交互。

**如何启用 MCP 服务器：**
打开 Mermaid Code → 点击左上角的菜单按钮 → 切换 **MCP Server** 状态为打开，随后 MCP 服务器将启动并监听 `http://localhost:37079/mcp`。（无需在您的机器上安装 Node.js 或 Python 环境）

**配置 MCP 客户端**（例如 Antigravity、Cursor 或任意标准 HTTP MCP 客户端）：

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

Claude Code 可通过命令行配置：

```sh
claude mcp add --transport http --scope user mermaid-code-mcp http://localhost:37079/mcp
```

**可用工具：**

| 工具              | 描述                                                                                                  |
| ----------------- | ----------------------------------------------------------------------------------------------------- |
| `list_diagrams`   | 获取当前 Mermaid Code 中的上下文信息，包括打开的文件夹位置、`.mmd` 文件列表以及当前展示的标签页信息。 |
| `preview_diagram` | 在 Draft 标签页中预览生成的图表                                                                       |
| `search_icons`    | 搜索可用图标（如 "kubernetes"、"aws s3"），获取可直接用在图表中的图标名称                             |

**使用样例 —— 编辑现有图表：**

```
"为当前图表添加一条错误处理的分支"
→ Agent 调用 list_diagrams 获取当前展示图表的文件路径
→ Agent 通过该路径读取文件内容
→ Agent 将修改后的图表代码写入文件
→ Mermaid Code 检测到文件内容变更，自动刷新当前图表
```

**使用样例 —— 预览生成的图表（不保存到文件）：**

```
"生成一个关于用户注册流程的图表"
→ Agent 生成 Mermaid 代码并调用 preview_diagram
→ Mermaid Code 直接展示生成的图表（Mermaid 代码位于 Draft 标签页中，用户可自行选择是否需要将其保存到文件）
```

**使用样例 —— 为图表添加图标：**

```
"为这张架构图里的各个服务添加图标"
→ Agent 用 "postgres"、"redis"、"nginx" 等关键词调用 search_icons
→ search_icons 返回可直接使用的图标名称（如 logos:postgresql、logos:redis）
→ Agent 将这些名称写入图表并刷新预览
```

> 若您的提示词触发了其他 MCP 的工具（例如 Figma MCP），这是正常现象 —— Mermaid Code MCP 不会强制要求 AI Agent 使用它，如果遇到工具冲突，可以尝试将提示词强调为：“在 Mermaid Code 中生成 mmd 图表”。

---

## 本地开发与构建

### 环境要求

- [Node.js](https://nodejs.org/en/) —— 版本见 [`.node-version`](.node-version)（对应 [`package.json`](package.json) 中的 `engines.node`）
- [pnpm](https://pnpm.io/installation) —— 版本见 [`package.json`](package.json) 中的 `packageManager`
- [Rust](https://rustup.rs/) 及 [Tauri 平台依赖](https://v2.tauri.app/start/prerequisites/)
- [Bun](https://bun.sh/) —— 用于编译内置 MCP 服务器二进制文件

### 启动与构建

```sh
pnpm install
pnpm build:mcp   # 首次运行或构建 Tauri 前必须执行一次
pnpm tauri:dev
```

构建完整桌面安装包（包含 MCP 服务器）：

```sh
pnpm tauri:build:full
```

---

## 故障排除

### 应用卡顿或崩溃

如果应用出现无响应或崩溃，可能是由于某张图表或配置导致 Mermaid 在渲染时挂起。

**解决办法：** 将疑似有问题的 `.mmd` 文件移出当前打开的目录，然后重新启动应用。待应用恢复响应后，再将文件移回，逐一排查导致问题的图表或配置。

---

## Star 历史

<a href="https://www.star-history.com/?repos=m8524769%2Fmermaid-code&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=m8524769/mermaid-code&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=m8524769/mermaid-code&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=m8524769/mermaid-code&type=date&legend=top-left" />
 </picture>
</a>

---

## 原始项目

本仓库 fork 自 [mermaid-live-editor](https://github.com/mermaid-js/mermaid-live-editor)，纯网页版本请访问：[mermaid.live](https://mermaid.live)
