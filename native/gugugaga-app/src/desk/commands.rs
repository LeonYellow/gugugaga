//! Everything the app can be told to do, whether by a shortcut, in the menu bar or in the palette.

use serde_json::{json, Value};
use std::collections::HashMap;

use gugugaga_kit::chrome::is_reading;
use gugugaga_kit::element::Key;
use gugugaga_kit::views::tell_field;

use super::editor::{is_markdown, Document};
use super::keys::Chord;
use super::settings::Page;
use super::Desk;

/// Goes through the tabs for as long as its key is held.
const RECENT: &str = "tab.previousRecent";

/// What has to be there before a command makes sense.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Needs {
    Nothing,
    Workspace,
    /// A workspace OR a project/folder-bound global chat.
    Home,
    Tab,
    /// A pane with a terminal.
    Pane,
    /// A terminal pane OR a native chat tab.
    PaneOrChat,
    Panes,
    /// A pane whose agent said what conversation it is in.
    AgentPane,
    Chat,
    /// A file with text in it.
    Document,
    /// An editor that has the keyboard.
    Writing,
    /// Something ⌘F looks through: such a file, or what changed.
    Text,
    /// Such a file, or a comparison.
    Changes,
    Markdown,
    /// Files that were chosen in the list, or the one in front.
    Files,
    /// The settings page is open.
    Settings,
}

pub enum Act {
    Do(fn(&mut Desk)),
    /// One of nine by its number, from zero. The shortcut is written with a 1.
    Pick(fn(&mut Desk, usize)),
}

pub struct Command {
    /// What the user's own shortcuts call it.
    pub id: &'static str,
    pub symbol: &'static str,
    /// In Chinese and in English.
    pub names: (&'static str, &'static str),
    pub keys: &'static [&'static str],
    pub needs: Needs,
    pub act: Act,
}

const fn command(
    id: &'static str,
    symbol: &'static str,
    names: (&'static str, &'static str),
    keys: &'static [&'static str],
    needs: Needs,
    act: fn(&mut Desk),
) -> Command {
    Command {
        id,
        symbol,
        names,
        keys,
        needs,
        act: Act::Do(act),
    }
}

/// In the order the palette offers them. When two share a shortcut, the first that can do something
/// does.
#[rustfmt::skip]
pub const COMMANDS: &[Command] = &[
    command("chat.new", "square.and.pencil", ("新聊天", "New Chat"),
        &["Mod+N"], Needs::Nothing, Desk::new_global_chat),
    command("tab.newSession", "square.and.pencil", ("在当前工作区新建聊天", "New Chat in Workspace"),
        &["Mod+Alt+N"], Needs::Workspace, Desk::new_workspace_session_here),
    command("workspace.create", "plus.square", ("新建工作区…", "New Workspace…"),
        &["Mod+Shift+N"], Needs::Nothing, Desk::new_workspace_here),
    command("tab.newAgent", "sparkles", ("新建 Agent 标签", "New Agent Tab"),
        &["Mod+Alt+T"], Needs::Workspace, Desk::start_default_agent),
    command("tab.newAgent.claude", "sparkles", ("新建 Claude 标签页", "New Claude Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("claude", super::agents::Start::default())),
    command("tab.newAgent.codex", "sparkles", ("新建 Codex 标签页", "New Codex Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("codex", super::agents::Start::default())),
    command("tab.newAgent.antigravity", "sparkles", ("新建 Antigravity 标签页", "New Antigravity Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("antigravity", super::agents::Start::default())),
    command("tab.newAgent.opencode", "sparkles", ("新建 OpenCode 标签页", "New OpenCode Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("opencode", super::agents::Start::default())),
    command("tab.newAgent.copilot", "sparkles", ("新建 GitHub Copilot 标签页", "New GitHub Copilot Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("copilot", super::agents::Start::default())),
    command("tab.newAgent.cursor", "sparkles", ("新建 Cursor 标签页", "New Cursor Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("cursor", super::agents::Start::default())),
    command("tab.newAgent.droid", "sparkles", ("新建 Droid 标签页", "New Droid Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("droid", super::agents::Start::default())),
    command("tab.newAgent.grok", "sparkles", ("新建 Grok 标签页", "New Grok Tab"),
        &[], Needs::Workspace, |desk| desk.open_agent("grok", super::agents::Start::default())),
    command("tab.newTerminal", "terminal", ("新建终端", "New Terminal"),
        &["Mod+T"], Needs::Workspace, Desk::new_terminal),
    command("chat.quoteSelection", "text.quote", ("引用到聊天", "Quote in Chat"),
        &["Mod+Shift+L"], Needs::Workspace, Desk::quote_selection),
    command("tab.openQuickCommandsMenu", "bolt", ("运行快捷命令…", "Run Quick Command…"),
        &[], Needs::Workspace, Desk::open_quick_commands_menu),
    command("quickCommands.add", "plus.circle", ("添加快捷命令…", "Add Quick Command…"),
        &[], Needs::Nothing, Desk::open_new_quick_command),
    command("projects.add", "folder.badge.plus", ("添加项目…", "Add Project…"),
        &[], Needs::Nothing, Desk::add_project),
    command("view.activity", "bell", ("活动", "Activity"),
        &[], Needs::Nothing, Desk::toggle_inbox),
    command("sidebar.revealCurrent", "scope", ("在侧栏里定位当前工作区", "Reveal Workspace in Sidebar"),
        &[], Needs::Workspace, Desk::reveal_current),
    command("sidebar.sleepingWorkspaces.toggle", "moon.zzz", ("隐藏或显示休眠的工作区", "Toggle Sleeping Workspaces"),
        &[], Needs::Nothing, Desk::toggle_sleeping),
    command("sidebar.childWorkspaces.toggle", "list.bullet.indent", ("折叠或展开下级工作区", "Toggle Child Workspaces"),
        &[], Needs::Workspace, Desk::toggle_children),
    command("workspace.editDetails", "note.text", ("编辑工作区详情…", "Edit Workspace Details…"),
        &[], Needs::Workspace, Desk::edit_current_details),
    command("view.plugins", "puzzlepiece.extension", ("插件", "Plugins"),
        &["Mod+Alt+X"], Needs::Nothing, |desk| desk.open_settings(Page::Plugins)),
    command("editor.addMarkdownNote", "text.bubble", ("添加 Markdown 批注…", "Add Markdown Note…"),
        &["Mod+Shift+A"], Needs::Markdown, Desk::open_markdown_note_dialog),
    command("view.history", "clock.arrow.circlepath", ("历史会话", "Session History"),
        &["Mod+Shift+Y"], Needs::Nothing, Desk::open_history),
    command("view.mission", "target", ("任务指挥室与目标空间", "Mission Control & Goal Room"),
        &[], Needs::Nothing, Desk::open_mission_control),
    command("worktree.palette", "command", ("命令面板…", "Command Palette…"),
        &["Mod+K"], Needs::Nothing, Desk::toggle_palette),
    command("worktree.quickOpen", "doc.text.magnifyingglass", ("快速打开文件…", "Go to File…"),
        &["Mod+P"], Needs::Workspace, Desk::open_files),
    command("sidebar.search.toggle", "text.magnifyingglass", ("在所有文件中搜索…", "Search in All Files…"),
        &["Mod+Shift+F"], Needs::Workspace, Desk::open_file_search),
    command("editor.goToDocumentSymbol", "number", ("转到文件中的符号…", "Go to Symbol in File…"),
        &["Mod+Shift+O"], Needs::Writing, Desk::open_document_symbols),
    command("tab.openMarkdown", "doc.richtext", ("打开 Markdown 文件…", "Open a Markdown File…"),
        &["Mod+Alt+O"], Needs::Workspace, Desk::open_markdown_files),
    command("editor.goToWorkspaceSymbol", "magnifyingglass", ("转到工作区符号…", "Go to Symbol in Workspace…"),
        &["Mod+Shift+S"], Needs::Workspace, Desk::open_workspace_symbols),
    command("editor.goToLine", "arrow.right.to.line", ("转到行…", "Go to Line…"),
        &["Ctrl+G"], Needs::Document, Desk::open_go_to_line),
    command("editor.goToDefinition", "arrow.up.right.square", ("转到定义", "Go to Definition"),
        &["F12"], Needs::Writing, Desk::go_to_definition),
    command("editor.peekDefinition", "rectangle.and.text.magnifyingglass", ("速览定义", "Peek Definition"),
        &["Alt+F12"], Needs::Writing, Desk::peek_definition),
    command("editor.findReferences", "location.magnifyingglass", ("查找所有引用", "Find All References"),
        &["Shift+F12"], Needs::Writing, Desk::find_references),
    command("editor.navigateBack", "chevron.left", ("返回上一处位置", "Go Back in Editor"),
        &["Ctrl+Minus"], Needs::Workspace, Desk::editor_nav_back),
    command("editor.navigateForward", "chevron.right", ("前进到下一处位置", "Go Forward in Editor"),
        &["Ctrl+Shift+Minus"], Needs::Workspace, Desk::editor_nav_forward),
    command("tab.newMarkdown", "square.and.pencil", ("新建 Markdown 文件", "New Markdown File"),
        &["Mod+Shift+M"], Needs::Workspace, Desk::new_markdown),
    command("file.new", "doc.badge.plus", ("新建文件…", "New File…"),
        &[], Needs::Workspace, Desk::new_file_here),
    command("folder.new", "folder.badge.plus", ("新建文件夹…", "New Folder…"),
        &[], Needs::Workspace, Desk::new_folder_here),
    command("sidebar.explorer.toggle", "folder", ("文件列表", "File List"),
        &["Mod+Shift+E"], Needs::Home, Desk::show_tree),
    command("sidebar.sourceControl.toggle", "plus.forwardslash.minus", ("改动", "Changes"),
        &["Mod+Shift+G"], Needs::Home, Desk::show_changes),
    command("changes.all", "rectangle.stack", ("查看所有改动", "Show All Changes"),
        &[], Needs::Workspace, Desk::look_at_all_changes),
    command("changes.graph", "point.3.connected.trianglepath.dotted", ("Git 图谱", "Git Graph"),
        &[], Needs::Workspace, Desk::open_current_graph),
    command("sourceControl.sendReviewNotes", "paperplane", ("把意见交给 Agent", "Send Notes to the Agent"),
        &[], Needs::Workspace, Desk::send_all_notes),
    command("editor.save", "square.and.arrow.down", ("保存", "Save"),
        &["Mod+S"], Needs::Document, Desk::save_current),
    command("editor.saveAll", "square.and.arrow.down.on.square", ("全部保存", "Save All"),
        &["Mod+Alt+S"], Needs::Workspace, Desk::save_all),
    command("editor.saveAs", "square.and.arrow.down", ("另存为…", "Save As…"),
        &["Mod+Shift+Alt+S"], Needs::Document, Desk::save_current_as),
    command("editor.toggleToc", "list.bullet.indent", ("显示或隐藏 Markdown 目录", "Toggle Markdown Outline"),
        &[], Needs::Markdown, Desk::toggle_md_toc),
    command("editor.mdBold", "bold", ("Markdown 加粗", "Markdown Bold"),
        &["Mod+B"], Needs::Markdown, |desk| desk.apply_md_format(super::editor::MdFormat::Bold)),
    command("editor.mdItalic", "italic", ("Markdown 斜体", "Markdown Italic"),
        &["Mod+I"], Needs::Markdown, |desk| desk.apply_md_format(super::editor::MdFormat::Italic)),
    command("editor.mdCode", "chevron.left.forwardslash.chevron.right", ("Markdown 行内代码", "Markdown Inline Code"),
        &["Mod+E"], Needs::Markdown, |desk| desk.apply_md_format(super::editor::MdFormat::Code)),
    command("editor.find", "magnifyingglass", ("在文件中查找…", "Find in File…"),
        &["Mod+F"], Needs::Text, |desk| desk.open_seek(false)),
    command("editor.replace", "arrow.left.arrow.right", ("在文件中替换…", "Replace in File…"),
        &["Mod+Alt+F"], Needs::Document, |desk| desk.open_seek(true)),
    command("editor.markdownPreview", "eye", ("Markdown 预览或源码", "Markdown Preview or Source"),
        &["Mod+Shift+V"], Needs::Markdown, Desk::toggle_reading),
    command("editor.toggleChangesView", "plus.forwardslash.minus", ("在正文里显示改动", "Show Changes in the Text"),
        &[], Needs::Document, Desk::toggle_contrast),
    command("editor.copyContext", "doc.on.clipboard", ("复制代码和位置", "Copy Code with Its Place"),
        &["Mod+Alt+C"], Needs::Writing, Desk::copy_with_place),
    command("editor.toggleComment", "number", ("注释或取消注释", "Toggle Comment"),
        &["Mod+Slash"], Needs::Document, Desk::toggle_comment),
    command("editor.toggleWordWrap", "arrow.turn.down.left", ("切换自动换行", "Toggle Word Wrap"),
        &["Alt+Z"], Needs::Document, Desk::toggle_wrapping),
    command("editor.selectNextOccurrence", "selection.pin.in.out", ("选择下一个相同词", "Add Selection to Next Find Match"),
        &["Mod+D"], Needs::Writing, Desk::select_next_occurrence),
    command("editor.selectAllOccurrences", "text.magnifyingglass", ("选择所有相同词", "Select All Occurrences"),
        &["Mod+Ctrl+G"], Needs::Writing, Desk::select_all_occurrences),
    command("editor.addCaretAbove", "arrow.up.to.line", ("在上一行添加光标", "Add Cursor Above"),
        &["Mod+Alt+ArrowUp"], Needs::Writing, Desk::add_caret_above),
    command("editor.addCaretBelow", "arrow.down.to.line", ("在下一行添加光标", "Add Cursor Below"),
        &["Mod+Alt+ArrowDown"], Needs::Writing, Desk::add_caret_below),
    command("editor.fold", "chevron.right", ("折叠当前代码块", "Fold"),
        &[], Needs::Writing, Desk::fold_here),
    command("editor.unfold", "chevron.down", ("展开当前代码块", "Unfold"),
        &[], Needs::Writing, Desk::unfold_here),
    command("editor.foldAll", "rectangle.compress.vertical", ("折叠全部代码块", "Fold All"),
        &[], Needs::Writing, |desk| desk.fold_all(true)),
    command("editor.unfoldAll", "rectangle.expand.vertical", ("展开全部代码块", "Unfold All"),
        &[], Needs::Writing, |desk| desk.fold_all(false)),
    command("editor.toggleVim", "keyboard", ("切换 Vim 模式", "Toggle Vim Mode"),
        &[], Needs::Nothing, Desk::toggle_vim),
    command("editor.toggleMinimap", "sidebar.right", ("切换小地图", "Toggle Minimap"),
        &[], Needs::Nothing, Desk::toggle_minimap),
    command("editor.toggleInlineBlame", "clock.arrow.circlepath", ("切换行内 Git Blame", "Toggle Inline Git Blame"),
        &[], Needs::Nothing, Desk::toggle_inline_blame),
    command("editor.nextChange", "arrow.down.doc", ("下一处改动", "Next Change"),
        &["F7"], Needs::Changes, |desk| desk.step_change(1)),
    command("editor.previousChange", "arrow.up.doc", ("上一处改动", "Previous Change"),
        &["Shift+F7"], Needs::Changes, |desk| desk.step_change(-1)),
    command("fileExplorer.copyPath", "doc.on.doc", ("复制文件路径", "Copy File Path"),
        &["Mod+Alt+C"], Needs::Files, |desk| desk.copy_paths(false)),
    command("fileExplorer.copyRelativePath", "doc.on.doc", ("复制相对路径", "Copy Relative Path"),
        &["Mod+Alt+Shift+C"], Needs::Files, |desk| desk.copy_paths(true)),
    command("fileExplorer.toggleDotfiles", "eye", ("显示或隐藏点文件", "Show or Hide Dotfiles"),
        &["Mod+Shift+Period"], Needs::Home, Desk::toggle_dotfiles),
    command("terminal.search", "magnifyingglass", ("在终端或聊天中查找…", "Find in Terminal or Chat…"),
        &["Mod+F"], Needs::PaneOrChat, Desk::open_find),
    command("chat.sayings", "text.bubble", ("跳到说过的话…", "Go to a Message…"),
        &[], Needs::Chat, Desk::open_sayings),
    command("terminal.toggleNativeChat", "bubble.left.and.text.bubble.right",
        ("用聊天的样子看 Agent，或回到终端", "Read the Agent as a Chat, or Go Back"),
        &["Mod+Shift+J"], Needs::AgentPane, Desk::toggle_reading_pane),
    command("terminal.splitRight", "rectangle.split.2x1", ("向右分屏", "Split Right"),
        &["Mod+D"], Needs::Pane, |desk| desk.split_pane("vertical")),
    command("terminal.splitDown", "rectangle.split.1x2", ("向下分屏", "Split Down"),
        &["Mod+Shift+D"], Needs::Pane, |desk| desk.split_pane("horizontal")),
    command("terminal.focusNextPane", "arrow.right.square", ("下一个窗格", "Next Pane"),
        &["Mod+BracketRight"], Needs::Panes, |desk| desk.step_pane(1)),
    command("terminal.focusPreviousPane", "arrow.left.square", ("上一个窗格", "Previous Pane"),
        &["Mod+BracketLeft"], Needs::Panes, |desk| desk.step_pane(-1)),
    command("terminal.expandPane", "arrow.up.left.and.arrow.down.right", ("放大或还原窗格", "Zoom Pane"),
        &["Mod+Shift+Enter"], Needs::Panes, Desk::toggle_expanded),
    command("terminal.equalizePaneSizes", "equal.square", ("均分窗格", "Equalize Panes"),
        &[], Needs::Panes, Desk::equalize_panes),
    command("terminal.setTitle", "character.cursor.ibeam", ("重命名窗格…", "Rename Pane…"),
        &[], Needs::Pane, Desk::rename_pane),
    command("terminal.clearPaneTitle", "eraser", ("清除窗格标题", "Clear Pane Title"),
        &[], Needs::Pane, Desk::clear_pane_title),
    command("terminal.copySessionId", "number", ("复制会话 ID", "Copy Session ID"),
        &[], Needs::Tab, Desk::copy_current_session_id),
    command("terminal.switchInputSource", "globe", ("切换输入法/语言（原生）", "Switch Input Source / Language (Native)"),
        &[], Needs::Pane, |_| {}),
    command("terminal.clear", "eraser", ("清空终端", "Clear Terminal"),
        &[], Needs::Pane, Desk::clear_terminal),
    command("terminal.closePane", "xmark", ("关闭窗格", "Close Pane"),
        &["Mod+W"], Needs::Pane, Desk::close_current),
    command("tab.close", "xmark.square", ("关闭标签", "Close Tab"),
        &["Mod+W"], Needs::Tab, Desk::close_current_tab),
    command("tab.closeAll", "xmark.square.fill", ("关闭所有编辑器标签页", "Close All Editor Tabs"),
        &["Mod+Alt+W"], Needs::Tab, Desk::close_all_tabs),
    command("tab.reopenClosed", "arrow.uturn.backward.square", ("恢复关闭的标签", "Reopen Closed Tab"),
        &["Mod+Shift+T"], Needs::Workspace, Desk::reopen_tab),
    command("tab.rename", "pencil", ("重命名标签…", "Rename Tab…"),
        &["Mod+R"], Needs::Tab, Desk::rename_current_tab),
    command("tab.nextAllTypes", "chevron.right.square", ("下一个标签", "Next Tab"),
        &["Mod+Shift+BracketRight"], Needs::Tab, |desk| desk.step_tab(1, false)),
    command("tab.previousAllTypes", "chevron.left.square", ("上一个标签", "Previous Tab"),
        &["Mod+Shift+BracketLeft"], Needs::Tab, |desk| desk.step_tab(-1, false)),
    command("tab.nextSameType", "chevron.right.square", ("下一个同类标签", "Next Tab of This Kind"),
        &["Mod+Alt+BracketRight"], Needs::Tab, |desk| desk.step_tab(1, true)),
    command("tab.previousSameType", "chevron.left.square", ("上一个同类标签", "Previous Tab of This Kind"),
        &["Mod+Alt+BracketLeft"], Needs::Tab, |desk| desk.step_tab(-1, true)),
    command("tab.nextTerminal", "chevron.right.square", ("下一个终端标签页", "Next Terminal Tab"),
        &["Ctrl+PageDown"], Needs::Tab, |desk| desk.step_terminal_tab(1)),
    command("tab.previousTerminal", "chevron.left.square", ("上一个终端标签页", "Previous Terminal Tab"),
        &["Ctrl+PageUp"], Needs::Tab, |desk| desk.step_terminal_tab(-1)),
    command(RECENT, "clock.arrow.circlepath", ("回到刚才的标签", "Last Used Tab"),
        &["Ctrl+Tab", "Ctrl+Shift+Tab"], Needs::Tab, Desk::last_used_tab),
    command("tab.moveLeft", "arrow.left.to.line", ("标签左移", "Move Tab Left"),
        &[], Needs::Tab, |desk| desk.shift_tab(-1)),
    command("tab.moveRight", "arrow.right.to.line", ("标签右移", "Move Tab Right"),
        &[], Needs::Tab, |desk| desk.shift_tab(1)),
    command("worktree.navigateUp", "arrow.up.square", ("上一个工作区", "Previous Workspace"),
        &["Mod+Shift+ArrowUp"], Needs::Nothing, |desk| desk.step_workspace(-1)),
    command("worktree.navigateDown", "arrow.down.square", ("下一个工作区", "Next Workspace"),
        &["Mod+Shift+ArrowDown"], Needs::Nothing, |desk| desk.step_workspace(1)),
    command("worktree.history.back", "chevron.backward", ("后退到之前的工作区", "Back to the Workspace Before"),
        &["Mod+Alt+ArrowLeft"], Needs::Nothing, |desk| desk.walk_back(1)),
    command("worktree.history.forward", "chevron.forward", ("前进到之后的工作区", "Forward to the Workspace After"),
        &["Mod+Alt+ArrowRight"], Needs::Nothing, |desk| desk.walk_back(-1)),
    command("workspace.rename", "pencil", ("重命名工作区…", "Rename Workspace…"),
        &["Mod+Alt+R"], Needs::Workspace, Desk::rename_current_space),
    command("workspace.sleep", "moon", ("休眠工作区", "Put Workspace to Sleep"),
        &[], Needs::Workspace, Desk::sleep_current_space),
    command("workspace.review", "tray.2", ("检查和清理工作区…", "Review Workspaces to Delete…"),
        &[], Needs::Nothing, Desk::open_tidying),
    command("workspace.delete", "trash", ("删除工作区…", "Delete Workspace…"),
        &["Mod+Shift+Backspace"], Needs::Workspace, Desk::delete_current_space),
    command("sidebar.left.toggle", "sidebar.left", ("显示或隐藏侧栏", "Toggle Sidebar"),
        &["Mod+B"], Needs::Nothing, Desk::toggle_sidebar),
    command("sidebar.focusWorktreeList", "sidebar.left", ("聚焦工作树列表", "Focus Worktree List"),
        &["Mod+Shift+0"], Needs::Nothing, Desk::focus_worktree_list),
    command("settings.search", "magnifyingglass", ("搜索设置", "Search Settings"),
        &["Mod+F"], Needs::Settings, Desk::focus_settings_search),
    command("view.toggleStatusBar", "menubar.dock.rectangle", ("显示或隐藏状态栏", "Toggle Status Bar"),
        &[], Needs::Nothing, Desk::toggle_status_bar),
    command("sidebar.right.toggle", "sidebar.right", ("显示或隐藏右侧栏", "Toggle Right Sidebar"),
        &["Mod+L"], Needs::Home, Desk::toggle_side),
    command("sidebar.projects.toggleCollapse", "rectangle.compress.vertical",
        ("折叠或展开所有项目", "Collapse or Expand All Projects"),
        &["Mod+Alt+P"], Needs::Nothing, Desk::fold_everything),
    command("zoom.in", "plus.magnifyingglass", ("放大", "Zoom In"),
        &["Mod+Equal", "Mod+Shift+Plus", "Mod+NumpadAdd"], Needs::Nothing, |desk| desk.zoom("in")),
    command("zoom.out", "minus.magnifyingglass", ("缩小", "Zoom Out"),
        &["Mod+Minus", "Mod+NumpadSubtract"], Needs::Nothing, |desk| desk.zoom("out")),
    command("zoom.reset", "1.magnifyingglass", ("实际大小", "Actual Size"),
        &["Mod+0"], Needs::Nothing, |desk| desk.zoom("reset")),
    command("app.settings", "gearshape", ("设置…", "Settings…"),
        &["Mod+Comma"], Needs::Nothing, |desk| desk.open_settings(Page::General)),
    command("app.shortcuts", "keyboard", ("快捷键…", "Keyboard Shortcuts…"),
        &[], Needs::Nothing, |desk| desk.open_settings(Page::Keys)),
    command("app.guide", "hand.wave", ("新手引导…", "Welcome Guide…"),
        &[], Needs::Nothing, Desk::open_guide),
    Command {
        id: "workspace.selectByIndex", symbol: "number.square", names: ("第 1–9 个工作区", "Workspace 1–9"),
        keys: &["Mod+1"], needs: Needs::Nothing, act: Act::Pick(Desk::pick_workspace),
    },
    Command {
        id: "tab.selectByIndex", symbol: "number.square", names: ("第 1–9 个标签", "Tab 1–9"),
        keys: &["Ctrl+1"], needs: Needs::Tab, act: Act::Pick(Desk::pick_tab),
    },
];

/// Which commands each combination of keys stands for.
#[derive(Default)]
pub struct Keymap {
    commands: HashMap<Chord, Vec<&'static Command>>,
    shown: HashMap<&'static str, Chord>,
}

/// Legacy command IDs previously written into user `keybindings.json`.
pub fn legacy_alias(id: &str) -> Option<&'static str> {
    match id {
        "view.issues" => Some("view.tasks"),
        "terminal.search" => Some("chat.find"),
        "browser.hardReload" => Some("browser.reloadIgnoringCache"),
        "browser.back" => Some("browser.goBack"),
        "browser.forward" => Some("browser.goForward"),
        "zoom.in" => Some("browser.zoomIn"),
        "zoom.out" => Some("browser.zoomOut"),
        "zoom.reset" => Some("browser.zoomReset"),
        _ => None,
    }
}

/// Platform-aware default shortcuts, avoiding Windows `Ctrl` collisions where macOS separates
/// `⌘` (`Mod`) from `⌃` (`Ctrl`).
pub fn default_keys_for_platform(command: &Command, windows: bool) -> &'static [&'static str] {
    if !windows {
        return command.keys;
    }
    match command.id {
        "editor.goToLine" => &["Mod+G"],
        "editor.selectAllOccurrences" => &["Mod+Alt+G"],
        "editor.navigateBack" => &["Alt+ArrowLeft"],
        "editor.navigateForward" => &["Alt+ArrowRight"],
        "tab.selectByIndex" => &["Alt+1"],
        _ => command.keys,
    }
}

pub fn default_keys(command: &Command) -> &'static [&'static str] {
    default_keys_for_platform(command, cfg!(windows))
}

impl Keymap {
    /// `own` is what the user changed: the shortcuts of an action, none for one that has no more.
    pub fn new(own: &Value) -> Self {
        Self::new_for_platform(own, cfg!(windows))
    }

    pub fn new_for_platform(own: &Value, windows: bool) -> Self {
        let mut map = Self::default();
        let chosen = |command: &Command| {
            let old = || legacy_alias(command.id).and_then(|old| own[old].as_array());
            own[command.id].as_array().or_else(old)
        };
        let read = |keys: Vec<&str>| -> Vec<Chord> {
            keys.into_iter()
                .filter_map(Chord::read)
                .map(|c| c.normalize_for_platform(windows))
                .collect()
        };
        let all = COMMANDS.iter().map(|command| {
            let usual = read(default_keys_for_platform(command, windows).to_vec());
            let own = chosen(command).map(|it| it.iter().filter_map(Value::as_str).collect());
            let all = own.map_or_else(|| usual.clone(), read);
            if let Some(first) = all.first() {
                map.shown.insert(command.id, first.clone());
            }
            let (kept, new): (Vec<_>, Vec<_>) = all.into_iter().partition(|it| usual.contains(it));
            ((command, new), (command, kept))
        });
        // A key the user gave to a command counts more than what others have from the beginning.
        let (new, kept): (Vec<_>, Vec<_>) = all.unzip();
        for (command, chords) in new.into_iter().chain(kept) {
            for chord in chords {
                let digits = '1'..='9';
                let all: Vec<Chord> = match command.act {
                    Act::Do(_) => vec![chord],
                    Act::Pick(_) => digits.map(|it| chord.with(&it.to_string())).collect(),
                };
                for chord in all {
                    map.commands.entry(chord).or_default().push(command);
                }
            }
        }
        map
    }

    /// The first shortcut of a command, for people.
    pub fn of(&self, id: &str) -> String {
        self.shown.get(id).map(Chord::symbols).unwrap_or_default()
    }
}

impl Desk {
    /// Learns the user's own shortcuts.
    pub(super) fn learn_keys(&mut self, snapshot: &Value) {
        self.settings_view.learn_keys(snapshot);
        self.keymap = Keymap::new(&snapshot["overrides"]);
        if let Some(problem) = snapshot["diagnostics"][0]["message"].as_str() {
            let said = self.say(
                "快捷键文件读不出来，先用默认的",
                "Your shortcuts file cannot be read, so the defaults apply",
            );
            self.complain(format!("{said}: {problem}"));
        }
    }

    pub(super) fn can(&self, command: &Command) -> bool {
        if let Some(agent) = command.id.strip_prefix("tab.newAgent.") {
            if self.agents_known && !self.installed.iter().any(|it| it == agent) {
                return false;
            }
        }
        self.can_be(command.needs)
    }

    fn can_be(&self, needs: Needs) -> bool {
        let pane = || self.current_pane();
        match needs {
            Needs::Nothing => true,
            Needs::Workspace => self.mode == super::Mode::Workspace && self.workspace.is_some(),
            Needs::Home => self.effective_home().is_some(),
            Needs::Tab => pane().is_some(),
            Needs::Pane => pane().is_some_and(|it| it.1.is_some()),
            Needs::PaneOrChat => {
                pane().is_some_and(|it| it.1.is_some()) || self.current_chat().is_some()
            }
            Needs::AgentPane => self.can_read_pane(),
            Needs::Panes => self.current_tab().is_some_and(|it| it.panes.len() > 1),
            Needs::Chat => self.current_chat().is_some(),
            Needs::Document => self.current_document().is_some_and(Document::is_text),
            Needs::Writing => self.current_editor().is_some_and(|it| it.has_keyboard()),
            Needs::Text => self.can_seek(),
            Needs::Changes => self.can_be(Needs::Document) || self.current_comparison().is_some(),
            Needs::Markdown => self.current_document().is_some_and(|doc| {
                is_markdown(&doc.path)
                    && !self.is_read(doc)
                    && doc.editor().is_some_and(|e| e.has_keyboard())
            }),
            Needs::Files => self.side.has_keys || self.current_file().is_some(),
            Needs::Settings => self.mode == super::Mode::Settings,
        }
    }

    /// Whether a key is a shortcut of the app. Everything else goes to whatever has the keyboard.
    pub(super) fn shortcut(&mut self, chord: &Chord) -> bool {
        if gugugaga_kit::chrome::is_composing(&self.window) {
            return false;
        }
        if self.switch_by_key(chord) || self.draw_by_key(chord) || self.view_by_key(chord) {
            return true;
        }
        if self.settings_view.records_keys() && !self.is_covered() {
            let chord = chord.clone();
            super::enter(move |desk| desk.record_keys(&chord));
            return true;
        }
        if chord.is_plain() && self.has_guide() && self.dialog.is_none() {
            match chord.key.as_str() {
                "Escape" => super::enter(Desk::leave_guide),
                "Enter" | "NumpadEnter" => super::enter(Desk::go_on_in_guide),
                _ => return false,
            }
            return true;
        }
        if chord.is_plain() && self.asks_only() {
            match chord.key.as_str() {
                "Escape" => super::enter(Desk::close_dialog),
                "Enter" | "NumpadEnter" => super::enter(Desk::confirm_by_key),
                _ => return false,
            }
            return true;
        }
        if chord.is_plain() && chord.key == "Escape" && self.is_covered() {
            // A field can have something open of its own, which goes first.
            if !tell_field(&self.window, Key::Escape) {
                super::enter(Desk::step_back);
            }
            return true;
        }
        // Whoever picked something means that, and not the agent in front of them.
        let picks = self.picks.any || self.inbox.picks.any || self.has_picked_changes();
        if chord.is_plain() && chord.key == "Escape" && picks && !self.is_covered() {
            super::enter(|desk| {
                desk.picks.clear();
                desk.inbox.picks.clear();
                desk.pick_no_changes();
            });
            return true;
        }
        if chord.is_plain() && chord.key == "Escape" && self.watches_helper() {
            super::enter(Desk::leave_helper);
            return true;
        }
        if chord.is_plain() && chord.key == "Escape" && self.mode == super::Mode::Settings {
            super::enter(Desk::escape_settings);
            return true;
        }
        if self.take_overview_key(chord) {
            return true;
        }
        if self.take_editor_overlay_key(chord) {
            return true;
        }
        if chord.is_plain() && self.take_walk_key(chord) {
            return true;
        }
        if self.answers(chord) || self.take_side_key(chord) || self.take_graph_key(chord) {
            return true;
        }
        let deletes = chord.command && !chord.shift && !chord.option && chord.key == "Backspace";
        if deletes && self.side.has_keys && !self.is_covered() {
            super::enter(Desk::delete_chosen_files);
            return true;
        }
        if chord.is_plain() && !chord.key.starts_with('F') {
            let types = chord.key.len() == 1 && !self.is_covered();
            let reads = is_reading(&self.window) && !self.watches_helper();
            if types && self.current_chat().is_some() && reads {
                // Whoever begins to write means the message, and not the text they just read.
                self.tree.focus("composer");
            }
            return self.take_plain_key(chord);
        }
        // A list over the form has the key for itself.
        let writes = self.draft.is_some() && self.pick.is_none();
        if chord.command && chord.key == "Enter" && writes {
            super::enter(Desk::create_workspace);
            return true;
        }
        if chord.command && chord.key == "Enter" && self.details.is_some() {
            super::enter(Desk::save_details);
            return true;
        }
        if chord.command && chord.key == "Enter" && self.quick.has_modal() {
            super::enter(Desk::submit_quick_draft);
            return true;
        }
        // Text fields never hear of Return while Command is held.
        let is_sent = chord.command && chord.key == "Enter" && !chord.shift && !self.is_covered();
        if is_sent && self.side.writes_message {
            super::enter(Desk::commit_by_key);
            return true;
        }
        let returns = chord.command && chord.key == "Enter";
        let sent = Key::Enter {
            command: true,
            shift: chord.shift,
            option: chord.option,
        };
        if returns && tell_field(&self.window, sent) {
            return true;
        }
        if self.take_find_key(chord) {
            return true;
        }
        let known = self.keymap.commands.get(chord).cloned();
        // Without Command it may be meant for the program in the terminal.
        let terminal_first = self.settings["terminalShortcutPolicy"] == "terminal-first";
        if terminal_first && !chord.command && self.terminal_has_keyboard() {
            return false;
        }
        let found = known.into_iter().flatten().find(|it| self.can(it));
        let Some(found) = found else {
            return false;
        };
        // What lies over the page keeps its keys to itself, but the palette closes as it opened, and
        // the tabs it lists have the keys of workspaces.
        if self.is_covered() && !(found.id == "worktree.palette" && self.palette.is_some()) {
            let is_pick = found.id == "workspace.selectByIndex" && self.palette.is_some();
            let lists = self.palette.as_ref().is_some_and(|it| it.lists_recent());
            if is_pick && lists {
                let at = chord.key.parse::<usize>().unwrap_or(1) - 1;
                super::enter(move |desk| desk.choose_recent(at));
            }
            return is_pick;
        }
        match found.act {
            // Left to macOS (e.g. Shift+Space input source switcher) instead of the terminal.
            _ if found.id == "terminal.switchInputSource" => return false,
            // It goes on for as long as its key is held.
            _ if found.id == RECENT => {
                let chord = chord.clone();
                super::enter(move |desk| desk.begin_switching(&chord));
            }
            Act::Do(act) => super::enter(act),
            Act::Pick(act) => {
                let at = chord.key.parse::<usize>().unwrap_or(1) - 1;
                super::enter(move |desk| act(desk, at));
            }
        }
        true
    }

    /// Does what a menu item or somebody else asks for by name.
    pub(super) fn run_command(&mut self, id: &str) {
        let known = COMMANDS.iter().find(|it| it.id == id);
        let Some(command) = known.filter(|it| self.can(it) && !self.is_covered()) else {
            return;
        };
        if let Act::Do(act) = command.act {
            act(self);
        }
    }

    // ---- the menu bar ----

    /// Keeps the menu bar in step with the language, the shortcuts, and what can be done.
    pub(super) fn show_menu_bar(&mut self) {
        let items = self.menu_bar();
        if self.menu != items {
            self.backend.show_menu(items.clone());
            self.menu = items;
        }
    }

    fn menu_bar(&self) -> Value {
        let role = |role: &str, zh, en| json!({ "role": role, "label": self.say(zh, en) });
        let item = |id: &str, zh, en, keys: &str| {
            let mut item = json!({ "id": id, "label": self.say(zh, en), "type": "normal" });
            if !keys.is_empty() {
                item["accelerator"] = json!(keys);
            }
            item
        };
        let line = || json!({ "type": "separator" });
        let own = |id: &str| {
            let Some(command) = COMMANDS.iter().find(|it| it.id == id) else {
                return line();
            };
            let mut item = json!({
                "id": format!("desk {id}"), "type": "normal", "enabled": self.can(command),
                "label": self.say(command.names.0, command.names.1),
            });
            if let Some(chord) = self.keymap.shown.get(id) {
                item["accelerator"] = json!(chord.accelerator());
            }
            item
        };
        let menu =
            |zh, en, items: Vec<Value>| json!({ "label": self.say(zh, en), "submenu": items });
        let mut about = role("about", "关于 咕咕嘎嘎", "About GuguGaga");
        about["version"] = json!(crate::backend::VERSION);
        let mut window = menu(
            "窗口",
            "Window",
            vec![
                role("minimize", "最小化", "Minimize"),
                role("zoom", "缩放", "Zoom"),
                line(),
                role("front", "前置全部窗口", "Bring All to Front"),
            ],
        );
        window["role"] = json!("window");
        json!([
            { "label": self.say("咕咕嘎嘎", "GuguGaga"), "submenu": [
                about,
                line(),
                own("app.settings"),
                line(),
                role("services", "服务", "Services"),
                line(),
                role("hide", "隐藏 咕咕嘎嘎", "Hide GuguGaga"),
                role("hideOthers", "隐藏其他", "Hide Others"),
                role("unhide", "全部显示", "Show All"),
                line(),
                item("quit", "退出 咕咕嘎嘎", "Quit GuguGaga", "CmdOrCtrl+Q"),
            ] },
            menu("文件", "File", vec![
                own("chat.new"),
                own("workspace.create"),
                own("tab.newTerminal"),
                own("tab.newAgent"),
                line(),
                own("projects.add"),
                own("worktree.quickOpen"),
                line(),
                own("file.new"),
                own("tab.newMarkdown"),
                own("editor.save"),
                own("editor.saveAll"),
                line(),
                own(if self.can_be(Needs::Pane) {
                    "terminal.closePane"
                } else {
                    "tab.close"
                }),
                own("tab.reopenClosed"),
            ]),
            menu("编辑", "Edit", vec![
                item("edit undo", "撤销", "Undo", "CmdOrCtrl+Z"),
                item("edit redo", "重做", "Redo", "Shift+CmdOrCtrl+Z"),
                line(),
                item("edit cut", "剪切", "Cut", "CmdOrCtrl+X"),
                item("edit copy", "复制", "Copy", "CmdOrCtrl+C"),
                item("edit paste", "粘贴", "Paste", "CmdOrCtrl+V"),
                item("edit selectAll", "全选", "Select All", "CmdOrCtrl+A"),
                own("chat.quoteSelection"),
                line(),
                own(if self.can_seek() {
                    "editor.find"
                } else {
                    "terminal.search"
                }),
                own("editor.replace"),
                own("sidebar.search.toggle"),
                line(),
                own("chat.sayings"),
            ]),
            menu("查看", "View", vec![
                own("worktree.palette"),
                own("sidebar.left.toggle"),
                own("sidebar.right.toggle"),
                own("view.toggleStatusBar"),
                own("sidebar.projects.toggleCollapse"),
                own("sidebar.childWorkspaces.toggle"),
                own("sidebar.sleepingWorkspaces.toggle"),
                own("sidebar.revealCurrent"),
                line(),
                own("sidebar.explorer.toggle"),
                own("sidebar.sourceControl.toggle"),
                own("sidebar.checks.toggle"),
                own("sidebar.ports.toggle"),
                line(),
                own("view.activity"),
                own("view.todos"),
                own("view.issues"),
                own("view.automations"),
                own("view.history"),
                own("view.mission"),
                own("view.ssh"),
                own("view.plugins"),
                line(),
                own("editor.markdownPreview"),
                own("editor.toggleWordWrap"),
                line(),
                own("zoom.reset"),
                own("zoom.in"),
                own("zoom.out"),
                line(),
                role("togglefullscreen", "切换全屏", "Toggle Full Screen"),
            ]),
            menu("工作区", "Workspace", vec![
                own("worktree.navigateUp"),
                own("worktree.navigateDown"),
                own("worktree.history.back"),
                own("worktree.history.forward"),
                line(),
                own("workspace.rename"),
                own("workspace.editDetails"),
                own("workspace.sleep"),
                own("workspace.delete"),
            ]),
            menu("标签", "Tab", vec![
                own("terminal.splitRight"),
                own("terminal.splitDown"),
                own("terminal.focusNextPane"),
                own("terminal.focusPreviousPane"),
                own("terminal.expandPane"),
                own("terminal.equalizePaneSizes"),
                line(),
                own("tab.nextAllTypes"),
                own("tab.previousAllTypes"),
                own("tab.previousRecent"),
                line(),
                own("tab.rename"),
                own("terminal.setTitle"),
                own("terminal.clear"),
                own("terminal.toggleNativeChat"),
            ]),
            window,
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_its_own_shortcuts() {
        let map = Keymap::new(&Value::Null);
        for command in COMMANDS {
            for keys in default_keys(command) {
                let chord = Chord::read(keys)
                    .unwrap_or_else(|| panic!("{keys}"))
                    .normalize_for_platform(cfg!(windows));
                assert!(map.commands[&chord].iter().any(|it| it.id == command.id));
            }
        }
        assert_eq!(
            map.of("tab.nextAllTypes"),
            if cfg!(target_os = "macos") {
                "⇧⌘]"
            } else {
                "Ctrl+Shift+]"
            }
        );
        assert_eq!(map.of("terminal.clear"), "");
        // Both close something; which one depends on what there is.
        let close = &map.commands[&Chord::read("Mod+W").unwrap()];
        assert_eq!(
            [close[0].id, close[1].id],
            ["terminal.closePane", "tab.close"]
        );
        // What is looked through depends on what is in front.
        let find = &map.commands[&Chord::read("Mod+F").unwrap()];
        assert_eq!(find.len(), 3);
        let ninth = Chord::read("Mod+9").unwrap();
        assert_eq!(map.commands[&ninth][0].id, "workspace.selectByIndex");
    }

    #[test]
    fn follows_the_users_own_shortcuts() {
        let own = json!({
            "worktree.palette": ["Mod+Shift+P", "Mod+K"], "tab.newTerminal": [], "tab.selectByIndex": ["Alt+1"],
            "terminal.clear": ["Mod+Shift+K"],
        });
        let map = Keymap::new(&own);
        assert_eq!(
            map.of("worktree.palette"),
            if cfg!(target_os = "macos") {
                "⇧⌘P"
            } else {
                "Ctrl+Shift+P"
            }
        );
        assert_eq!(map.of("tab.newTerminal"), "");
        assert!(!map.commands.contains_key(&Chord::read("Mod+T").unwrap()));
        assert!(map.commands.contains_key(&Chord::read("Alt+4").unwrap()));
        assert!(!map.commands.contains_key(&Chord::read("Ctrl+4").unwrap()));
        assert_eq!(
            map.of("terminal.clear"),
            if cfg!(target_os = "macos") {
                "⇧⌘K"
            } else {
                "Ctrl+Shift+K"
            }
        );
    }

    #[test]
    fn puts_only_new_keys_of_the_user_first() {
        let first = |own: Value, keys: &str| {
            let map = Keymap::new(&own);
            map.commands[&Chord::read(keys).unwrap()][0].id
        };
        let taken = json!({ "app.settings": ["Mod+Shift+U"] });
        assert_eq!(first(taken, "Mod+Shift+U"), "app.settings");
        // Another key for closing a tab changes nothing for the one that also closes panes.
        let more = json!({ "tab.close": ["Mod+W", "Mod+Shift+J"] });
        assert_eq!(first(more.clone(), "Mod+W"), "terminal.closePane");
        assert_eq!(first(more.clone(), "Mod+Shift+J"), "tab.close");
        assert_eq!(
            Keymap::new(&more).of("tab.close"),
            if cfg!(target_os = "macos") {
                "⌘W"
            } else {
                "Ctrl+W"
            }
        );
    }

    #[test]
    fn windows_keymap_avoids_ctrl_collisions() {
        let map = Keymap::new_for_platform(&Value::Null, true);
        let chord = |s: &str| Chord::read(s).unwrap().normalize_for_platform(true);
        // Ctrl+1 selects workspace; Alt+1 selects tab — zero collision.
        assert_eq!(map.commands[&chord("Mod+1")].len(), 1);
        assert_eq!(
            map.commands[&chord("Mod+1")][0].id,
            "workspace.selectByIndex"
        );
        assert_eq!(map.commands[&chord("Alt+1")].len(), 1);
        assert_eq!(map.commands[&chord("Alt+1")][0].id, "tab.selectByIndex");
        // Ctrl+G goes to line; Ctrl+Alt+G selects all occurrences — zero collision.
        assert_eq!(map.commands[&chord("Mod+G")].len(), 1);
        assert_eq!(map.commands[&chord("Mod+G")][0].id, "editor.goToLine");
        assert_eq!(map.commands[&chord("Mod+Alt+G")].len(), 1);
        assert_eq!(
            map.commands[&chord("Mod+Alt+G")][0].id,
            "editor.selectAllOccurrences"
        );
        // Ctrl+- only zooms; Alt+Left/Right navigates editor — zero collision.
        assert!(!map.commands[&chord("Mod+Minus")]
            .iter()
            .any(|c| c.id == "editor.navigateBack"));
        assert_eq!(
            map.commands[&chord("Alt+ArrowLeft")][0].id,
            "editor.navigateBack"
        );
        assert_eq!(
            map.commands[&chord("Alt+ArrowRight")][0].id,
            "editor.navigateForward"
        );
        // Ctrl+Tab normalizes onto Mod+Tab so Windows `surface.ts` Ctrl+Tab matches Keymap.
        assert_eq!(map.commands[&chord("Mod+Tab")][0].id, RECENT);
    }
}
