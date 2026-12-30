# 咕咕嘎嘎 (GuguGaga)

[English](./README.md) | 简体中文

**咕咕嘎嘎（GuguGaga）** 是一款使用**纯 Rust** 构建的轻量级原生 AI 开发环境（macOS 原生 AppKit / Windows 原生 WebView2 Surface）——彻底脱离 Electron 与内置 Chromium，具备极快冷启动速度与极低内存占用。

它将多厂商 AI 编码智能体、Git Worktree 工作区、纯 Rust 代码编辑器、离线文档查看器、本地 Git 工作流和独立 PTY / ConPTY 终端宿主整合进一个原生桌面应用中，支持 **macOS 与 Windows x64**。

![GuguGaga 工作区](./docs/images/workspace.png)

![GuguGaga AI 聊天](./docs/images/chat.png)

## 核心特性

- **纯 Rust 与跨平台原生界面**：macOS 直接构建在 AppKit / CoreText / TextKit 1 之上，Windows 采用原生 WebView2 Surface + ConPTY，打包体积约 ~33 MB，内存占用极低。
- **多厂商 AI 聊天（`⌘N`）**：
  - 兼容本机安装的 **Claude Code**、**Codex**、**OpenCode** 与 **Antigravity**。
  - 支持全局独立聊天（`⌘N`），可在输入框底部随时绑定、切换或解绑项目与本地文件夹，并支持按需自动创建 Git Worktree 隔离工作区。
  - 统一可搜索模型选择器，支持**同一会话内跨厂商无缝切换模型并自动增量桥接上下文**。
  - 支持回合级 **Shadow Git 索引检查点与安全回滚预检**、带停滞熔断的 **`/goal` 自动验证闭环**、终端聊天视图（`⇧⌘J`）、消息排队、斜杠命令、技能目录发现以及原生 CLI MCP 配置。
- **工作区与终端**：
  - 支持项目、Git Worktree 工作区、文件夹工作区、嵌套父子层级、活动收件箱、多标签与分屏。
  - 基于 `alacritty_terminal` 的独立 PTY 终端宿主，支持 **DEC 2026 同步输出**（无闪烁 TUI 渲染）、滚动回溯查找、快捷命令、命令面板（`⌘K`）和快速打开（`⌘P`）。
- **代码编辑器与离线查看器**：
  - 纯 Rust TextKit 1 编辑器，支持 TextMate/Oniguruma 语法高亮、**纯 Rust 多语言 LSP 桥**（诊断、悬停、跳转定义、查找引用、补全）、Vim 模式、小地图、粘性滚动、代码折叠、多光标与列选、符号大纲和保存时格式化。
  - 离线 Markdown 预览（内置 **Mermaid** 与 **KaTeX**）、内联 PDF 查看器、CSV/TSV 表格编辑、Jupyter `.ipynb` 查看与 Python 内核桥、图片/SVG 灯箱标注以及音视频播放器。
- **本地 Git 工作流**：
  - 改动列表、可编辑的单文件行内/并排差异与评审意见发送条、交互式 Git 图谱与历史、冲突逐处解决、分支选择、对比与变基。
- **用量、额度与定制**：
  - 跨厂商 Token 用量统计、状态栏实时额度/费用显示，以及**进程树 CPU/内存资源监控**（支持查看与终止子进程）。
  - 设置（`⌘,`）、整体界面缩放（`⌘+` / `⌘-`）、自定义快捷键、新手引导，以及仅读取数据的主题/图标/语法插件系统。

## 架构概览

| 路径                    | 职责                                                                                                      |
| ----------------------- | --------------------------------------------------------------------------------------------------------- |
| `native/gugugaga-core/` | 纯 Rust `#![forbid(unsafe_code)]` 核心库：文档缓冲区、LSP 编解码、符号索引、计价与线协议                  |
| `native/gugugaga-kit/`  | 声明式原生控件库（macOS AppKit / TextKit 1 与 Windows WebView2 Surface）、终端视图、TextMate 语法引擎     |
| `native/gugugaga-app/`  | 原生桌面主程序：桌面界面（`src/desk/`，`#![deny(unsafe_code)]`）、后端（`src/backend/`）、PTY/ConPTY 宿主 |
| `gugugaga/host/`        | Windows WebView2 Surface 脚本（`surface.html`/`surface.js`）与离线查看器资源（Mermaid/KaTeX/PDF/Media）   |
| `resources/plugins/`    | 内置的纯数据 VS Code 默认主题与 GitHub 主题插件                                                           |
| `gugugaga/`             | 统一命令入口（`gugugaga.mjs`）、构建打包脚本、隐藏截图与端到端冒烟测试框架                                |

## 环境要求

- **macOS 13.4+**（推荐 Apple Silicon，亦支持 Intel）或 **Windows 10/11 x64**（需系统自带 Edge WebView2 Runtime）
- **macOS**：Xcode Command Line Tools（`xcode-select --install`）；**Windows**：Visual Studio Build Tools（MSVC C++ 工作负载）
- **Rust** stable 工具链（含 `rustfmt` 与 `clippy`）
- **Node.js**（仅用于运行 `node gugugaga/gugugaga.mjs`；固定版本的 Node/pnpm 会隔离安装在 `.git/gugugaga-tools`）

## 构建与打包

```bash
git clone https://github.com/LeonYellow/gugugaga.git
cd gugugaga

# 安装固定本地 Node/pnpm 工具链与查看器依赖
node gugugaga/gugugaga.mjs setup

# 构建 Surface / 离线查看器资源与 Rust 原生主程序
node gugugaga/gugugaga.mjs build

# 打包 dist/咕咕嘎嘎.app（macOS）或 dist/GuguGaga-win64.zip（Windows 便携版）
node gugugaga/gugugaga.mjs pack
```

### 常用开发命令

统一通过 `node gugugaga/gugugaga.mjs` 执行：

| 命令                                      | 用途                                                            |
| ----------------------------------------- | --------------------------------------------------------------- |
| `node gugugaga/gugugaga.mjs setup`        | 安装固定工具链和依赖                                            |
| `node gugugaga/gugugaga.mjs build`        | 编译离线查看器资源与 Rust 原生主程序（支持 `--quick` 快速构建） |
| `node gugugaga/gugugaga.mjs pack`         | 打包成 `dist/咕咕嘎嘎.app` 并后台隐藏启动验证（支持 `--quick`） |
| `node gugugaga/gugugaga.mjs dev`          | 编译并启动可见窗口供日常使用                                    |
| `node gugugaga/gugugaga.mjs shot out.png` | 后台隐藏启动、用临时配置截图并退出                              |
| `node gugugaga/gugugaga.mjs smoke [流程]` | 后台隐藏运行端到端冒烟流程                                      |
| `node gugugaga/gugugaga.mjs memory`       | 测量真实进程内存占用并校验预算                                  |
| `node gugugaga/gugugaga.mjs check`        | 运行 harness、`oxfmt`、`oxlint` 与 `cargo fmt` 检查             |

## 内置命令行（CLI）

咕咕嘎嘎提供本地 CLI（`gugugaga`）用于脚本和智能体协作：

```bash
gugugaga status
gugugaga repo list
gugugaga worktree list
gugugaga worktree create feat --base-branch main
gugugaga chat list
gugugaga chat read --id <chat_id>
gugugaga terminal list
gugugaga terminal send --terminal term_1 --text "cargo test" --enter
gugugaga file open --path src/main.rs --line 42
```

## 参与贡献

欢迎提交 Issue 与 Pull Request！请先阅读 [CONTRIBUTING.md](./CONTRIBUTING.md)，提交前确保 `node gugugaga/gugugaga.mjs check` 与相关测试通过。

## 安全反馈

漏洞报告方式请参见 [SECURITY.md](./SECURITY.md)。

## 开源许可

咕咕嘎嘎基于 [MIT License](./LICENSE) 开源。第三方依赖致谢请见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)。
