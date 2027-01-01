//! The settings that are a plain choice: what each is called, and what can be chosen. Pages and the
//! search are both made from this. Only what has an effect in this interface is here.

/// The same in Chinese and in English.
pub type Said = (&'static str, &'static str);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    General,
    Look,
    Usage,
    Agents,
    Models,
    Chat,
    Skills,
    Terminal,
    Quick,
    Editor,
    Git,
    Cleanup,
    Notices,
    Keys,
    Plugins,
    Rights,
    /// One of the user's projects.
    Project,
}

pub enum Kind {
    Switch,
    /// A switch that is on when the setting is not.
    Reversed,
    /// What is stored for each choice, and its name.
    Choice(&'static [(&'static str, Said)]),
    Number {
        least: f64,
        most: f64,
        step: f64,
        unit: Said,
    },
    /// A line of text, with what stands there while it is empty.
    Text(Said),
    Font,
    Folder,
}

pub struct Setting {
    /// Its name, and that of a part of it after a dot.
    pub key: &'static str,
    pub title: Said,
    pub about: Said,
    pub kind: Kind,
    /// It only matters while another setting has one of these values.
    pub when: Option<(&'static str, &'static [&'static str])>,
}

pub struct Part {
    pub title: Said,
    pub rows: &'static [Setting],
}

pub struct Sheet {
    pub page: Page,
    pub symbol: &'static str,
    pub title: Said,
    pub parts: &'static [Part],
    /// More words that lead here, for what is not in the table.
    pub words: &'static str,
}

const NONE: Said = ("", "");

const fn row(key: &'static str, title: Said, about: Said, kind: Kind) -> Setting {
    Setting {
        key,
        title,
        about,
        kind,
        when: None,
    }
}

const fn row_when(
    when: (&'static str, &'static [&'static str]),
    key: &'static str,
    title: Said,
    about: Said,
    kind: Kind,
) -> Setting {
    Setting {
        key,
        title,
        about,
        kind,
        when: Some(when),
    }
}

/// The groups of the list on the left, each with its pages. The first has no title.
pub const GROUPS: &[(Said, &[Page])] = &[
    (NONE, &[Page::General, Page::Look, Page::Usage]),
    (
        ("智能体", "Agents"),
        &[Page::Agents, Page::Models, Page::Chat, Page::Skills],
    ),
    (
        ("工作区", "Workspaces"),
        &[
            Page::Terminal,
            Page::Quick,
            Page::Editor,
            Page::Git,
            Page::Cleanup,
        ],
    ),
    (
        ("应用", "App"),
        &[Page::Notices, Page::Keys, Page::Plugins, Page::Rights],
    ),
];

#[rustfmt::skip]
pub const SHEETS: &[Sheet] = &[
    Sheet {
        page: Page::General, symbol: "gearshape", title: ("通用", "General"),
        words: "打开方式 open in vscode cursor 命令行 gugugaga cli 版本 version",
        parts: &[
            Part { title: ("工作区", "Workspaces"), rows: &[
                row("workspaceDir", ("工作区文件夹", "Workspace Folder"),
                    ("新工作区放在这里", "New workspaces go here"), Kind::Folder),
                row("nestWorkspaces", ("按项目分文件夹", "A Folder for Each Project"),
                    ("每个项目的工作区放进各自的文件夹", "Workspaces of a project share a folder of their own"), Kind::Switch),
            ] },
            Part { title: ("标签", "Tabs"), rows: &[
                row("ctrlTabOrderMode", ("标签页顺序", "Tab Order"),
                    ("按最近使用顺序或标签条位置切换标签页", "Cycle through tabs by last use or by tab strip position"), Kind::Choice(&[
                    ("mru", ("最近使用", "Most recent")), ("sequential", ("标签条顺序", "Tab strip order")),
                ])),
                row("editorPreviewTabsEnabled", ("预览标签", "Preview Tabs"),
                    ("单击打开的文件共用一个标签，直到编辑或双击它", "Files opened with one click share a tab until you edit or double-click it"), Kind::Switch),
                row("skipCloseTerminalWithRunningProcessConfirm", ("关闭还在运行的标签前先问", "Ask Before Closing What Still Runs"),
                    ("里面有命令在跑，或 Agent 在干活时", "When a command or an agent is at work in there"), Kind::Reversed),
                row("confirmClosePinnedTab", ("关闭固定的标签前先问", "Ask Before Closing Pinned Tabs"), NONE, Kind::Switch),
            ] },
            Part { title: ("删除", "Deleting"), rows: &[
                row("skipDeleteChatConfirm", ("删除聊天前先问", "Ask Before Deleting Chats"), NONE, Kind::Reversed),
            ] },
            Part { title: ("电脑", "Computer"), rows: &[
                row("keepComputerAwakeWhileAgentsRun", ("Agent 干活时不让电脑睡", "Stay Awake While Agents Work"),
                    ("做完就恢复。合上盖子仍会睡", "Until they are done. Closing the lid still puts it to sleep"), Kind::Switch),
                row_when(("keepComputerAwakeWhileAgentsRun", &["true"]), "keepScreenOn", ("屏幕也保持亮着", "Keep the Screen On Too"), NONE, Kind::Switch),
            ] },
        ],
    },
    Sheet {
        page: Page::Look, symbol: "paintbrush", title: ("外观", "Appearance"),
        words: "主题 theme 配色 color 深色 浅色 dark light 语言 language",
        parts: &[
            Part { title: ("界面", "Interface"), rows: &[
                row("theme", ("明暗", "Light or Dark"), NONE, Kind::Choice(&[
                    ("system", ("跟随系统", "System")), ("light", ("浅色", "Light")), ("dark", ("深色", "Dark")),
                ])),
                row("uiLanguage", ("语言", "Language"), NONE, Kind::Choice(&[
                    ("system", ("跟随系统", "System")), ("zh", ("中文", "中文")), ("en", ("English", "English")),
                ])),
                row("botsEnabled", ("在侧栏显示 Bots", "Show Bots in the Sidebar"),
                    ("关掉后它们不再接收消息，也不按时运行；文件、记忆和聊天都留着", "Without it they hear nothing and run nothing. Their files, memories and chats stay"), Kind::Switch),
            ] },
            Part { title: ("侧栏上方显示", "At the Top of the Sidebar"), rows: &[
                row("showTodosButton", ("在侧栏显示待办", "Show Todos in Sidebar"),
                    ("藏起来的在菜单栏和命令面板里都还找得到", "What is hidden is still in the menu bar and command palette"), Kind::Switch),
                row("showTasksButton", ("在侧栏显示 GitHub", "Show GitHub in Sidebar"), NONE, Kind::Switch),
                row("showAutomationsButton", ("在侧栏显示自动化", "Show Automations in Sidebar"), NONE, Kind::Switch),
                row("showHistoryButton", ("在侧栏显示历史会话", "Show Session History in Sidebar"), NONE, Kind::Switch),
                row("showMissionButton", ("在侧栏显示指挥室", "Show Mission Control in Sidebar"), NONE, Kind::Switch),
                row("showRemoteHostsButton", ("在侧栏显示远程主机", "Show Remote Hosts in Sidebar"), NONE, Kind::Switch),
            ] },
        ],
    },
    Sheet { page: Page::Usage, symbol: "chart.bar", title: ("用量", "Usage"), words: "费用 token cost 额度 limit", parts: &[] },
    Sheet {
        page: Page::Agents, symbol: "sparkles", title: ("智能体", "Agents"),
        words: "agent claude codex antigravity opencode kimi 默认 default 权限 permission 额度 模型替换 命令 command 参数 arguments 环境变量 env",
        parts: &[],
    },
    Sheet {
        page: Page::Models, symbol: "square.stack.3d.up", title: ("模型", "Models"),
        words: "model provider api key openai anthropic base url 扫描 校验 模型接口 自定义 中转 智谱 glm",
        parts: &[],
    },
    Sheet {
        page: Page::Chat, symbol: "bubble.left.and.bubble.right", title: ("聊天", "Chats"), words: "chat",
        parts: &[
            Part { title: NONE, rows: &[
                row("nativeChatSendShortcut", ("发送消息的快捷键", "Send Messages With"),
                    ("选择 ⌘ Enter 或 ⇧ Enter 后，按 Enter 换行", "Choose ⌘ Enter or ⇧ Enter to add new lines with Enter"), Kind::Choice(&[
                    ("enter", ("Enter", "Enter")), ("mod-enter", ("⌘ Enter", "⌘ Enter")), ("shift-enter", ("⇧ Enter", "⇧ Enter")),
                ])),
                row("nativeChatQueueFollowUps", ("干活时发的消息先排队", "Queue What You Send While It Works"),
                    ("默认开启：按回车安全排队，按住 ⌘/Ctrl 或 ⌘↩/Ctrl+Enter 立即引导（不支持注入的 ACP 模型将中断并发送）",
                     "On by default: Enter queues safely while working; hold ⌘/Ctrl or press ⌘↩/Ctrl+Enter to steer immediately"), Kind::Switch),
                row("nativeChatScrollToLatestOnSend", ("发送时滚动到最新消息", "Scroll to Latest When Sending"),
                    ("发送消息时跟随回复，即使你已向上滚动", "Follow the reply when you send a message, even if you’ve scrolled up"), Kind::Switch),
                row("nativeChatComposerSpellcheck", ("拼写检查和自动更正", "Spellcheck and Autocorrect"),
                    ("在聊天框中为拼写错误添加下划线并应用系统文本替换", "Underline misspellings and apply system text replacements in the chat box"), Kind::Switch),
                row("nativeChatComposerDetails", ("显示文件夹和分支", "Show Folder and Branch"),
                    ("在消息框下方显示当前文件夹与分支选择器", "Show the current folder and branch picker below the message box"), Kind::Switch),
                row("nativeChatContinueInTerminalButton", ("显示“在终端中继续”按钮", "Show Continue in Terminal Button"),
                    ("在聊天顶栏显示直接转到终端继续的按钮", "Show a quick button in the chat header to fork into a terminal"), Kind::Switch),
                row("nativeChatLinkPreviews", ("链接预览", "Link Previews"),
                    ("将鼠标悬停在聊天或终端中的网页链接上即可预览", "Hover over web links in chat or the terminal to preview them"), Kind::Switch),
            ] },
            Part { title: ("外观", "Appearance"), rows: &[
                row("nativeChatAppearance.matchTerminalInterface", ("匹配终端外观", "Match Terminal Interface"),
                    ("让聊天字号与终端保持同步", "Keep chat text size in sync with your terminal"), Kind::Switch),
                row_when(("nativeChatAppearance.matchTerminalInterface", &["false"]), "nativeChatAppearance.contrast",
                    ("对比度", "Contrast"), ("调整文字相对于聊天背景的亮度", "Adjust text brightness against the chat background"),
                    Kind::Number { least: 50.0, most: 150.0, step: 10.0, unit: ("%", "%") }),
                row_when(("nativeChatAppearance.matchTerminalInterface", &["false"]), "nativeChatAppearance.fontSize",
                    ("文字大小", "Text Size"), ("适用于消息、活动和输入框。在聊天中用 ⌘+ 或 ⌘- 调整", "Applies to messages, activity and input. Adjust in chat with ⌘+ or ⌘-"),
                    Kind::Number { least: 12.0, most: 28.0, step: 1.0, unit: ("px", "px") }),
                row("nativeChatAppearance.codeFontSize", ("代码文字大小", "Code Text Size"),
                    ("代码块、命令和工具输出", "Code blocks, commands and tool output"),
                    Kind::Number { least: 10.0, most: 24.0, step: 1.0, unit: ("px", "px") }),
                row("nativeChatAppearance.lineHeight", ("行高", "Line Height"),
                    ("消息段落和列表的行间距", "Line spacing for message paragraphs and lists"),
                    Kind::Number { least: 1.2, most: 2.2, step: 0.1, unit: ("倍", "×") }),
                row("nativeChatAppearance.width", ("宽度", "Width"),
                    ("限制消息和输入框的宽度", "Limit the width of messages and the message box"), Kind::Choice(&[
                    ("comfortable", ("舒适", "Comfortable")), ("wide", ("宽", "Wide")), ("full", ("全宽", "Full")),
                ])),
            ] },
            Part { title: ("回合活动", "Turn Activity"), rows: &[
                row("nativeChatTurnDiffSummary", ("每轮文件更改", "File Changes per Turn"),
                    ("在每轮结束时列出已更改的文件", "Summarize edited files at the end of each turn"), Kind::Switch),
                row("nativeChatOpenedPullRequests", ("已创建的拉取请求", "Opened Pull Requests"),
                    ("列出每轮创建的拉取请求，包括标题和行数", "List pull requests opened each turn with titles and line counts"), Kind::Switch),
            ] },
            Part { title: ("内存和上下文", "Memory and Context"), rows: &[
                row("nativeChatIdleStopMinutes", ("空闲多久后结束 Agent", "End Idle Agents After"),
                    ("释放内存。发下一条消息时自动启动，接着原来的对话", "This frees memory. Your next message starts it again where it was"), Kind::Choice(&[
                    ("5", ("5 分钟", "5 minutes")), ("15", ("15 分钟", "15 minutes")), ("30", ("30 分钟", "30 minutes")),
                    ("60", ("1 小时", "1 hour")), ("240", ("4 小时", "4 hours")), ("0", ("从不", "Never")),
                ])),
                row("nativeChatLongContextAction", ("上下文快满时", "When the Context Fills Up"),
                    ("不能压缩的 Agent 会改为新开对话", "Agents that cannot compact begin a new chat instead"), Kind::Choice(&[
                    ("manual", ("什么都不做", "Do Nothing")), ("compact", ("自动压缩", "Compact It")),
                    ("new-session", ("新开对话接着做", "Go On in a New Chat")),
                ])),
                row_when(("nativeChatLongContextAction", &["compact", "new-session"]), "nativeChatLongContextThreshold",
                    ("用到多少算快满", "Counts as Full At"), NONE, Kind::Number { least: 50.0, most: 90.0, step: 5.0, unit: ("%", "%") }),
            ] },
            Part { title: ("智能体会话搜索", "Agent Session Search"), rows: &[
                row("aiVaultSearch.enabled", ("搜索会话内容", "Search Inside Sessions"),
                    ("启用本地智能体会话全文检索，方便查找历史消息", "Enable full-text search across local agent session transcripts"), Kind::Switch),
            ] },
        ],
    },
    Sheet { page: Page::Skills, symbol: "wand.and.stars", title: ("技能", "Skills"), words: "skill SKILL.md", parts: &[] },
    Sheet {
        page: Page::Quick, symbol: "bolt", title: ("快捷命令", "Quick Commands"),
        words: "命令 提示词 command prompt 一键 运行 run", parts: &[],
    },
    Sheet {
        page: Page::Terminal, symbol: "terminal", title: ("终端", "Terminal"), words: "配色 theme 会话 sessions shell",
        parts: &[
            Part { title: ("文字", "Text"), rows: &[
                row("terminalFontFamily", ("字体", "Font"), NONE, Kind::Font),
                row("terminalFontSize", ("字号", "Size"), ("⌘+ 和 ⌘- 也能调当前窗格", "⌘+ and ⌘- zoom the focused pane"),
                    Kind::Number { least: 8.0, most: 32.0, step: 1.0, unit: ("点", "pt") }),
                row("terminalLineHeight", ("行高", "Line Height"), NONE,
                    Kind::Number { least: 0.8, most: 2.0, step: 0.05, unit: ("倍", "×") }),
                row("terminalBoldBrightColors", ("以亮色绘制粗体文本", "Bold Text in Bright Colors"),
                    ("为粗体文本使用基础 ANSI 颜色的明亮版本", "Use brighter versions of the eight base ANSI colors for bold text"), Kind::Switch),
                row("terminalMinimumContrastRatio", ("色彩对比", "Color Contrast"),
                    ("提高可读性，或保留应用的原始颜色", "Improve readability or keep the app’s original colors"), Kind::Choice(&[
                    ("auto", ("自动", "Automatic")), ("off", ("关闭", "Off")),
                    ("3", ("3:1", "3:1")), ("4.5", ("4.5:1", "4.5:1")), ("7", ("7:1", "7:1")),
                ])),
                row("terminalInactivePaneOpacity", ("非活动窗格不透明度", "Inactive Pane Opacity"),
                    ("调暗未聚焦的窗格", "Dim unfocused panes"),
                    Kind::Number { least: 0.2, most: 1.0, step: 0.05, unit: ("", "") }),
                row("terminalDividerThicknessPx", ("分隔线粗细", "Divider Thickness"),
                    ("窗格分隔线宽度", "Width of the line between panes"),
                    Kind::Number { least: 1.0, most: 12.0, step: 1.0, unit: ("px", "px") }),
                row("terminalPaddingX", ("水平内边距", "Horizontal Padding"), NONE,
                    Kind::Number { least: 0.0, most: 64.0, step: 2.0, unit: ("px", "px") }),
                row("terminalPaddingY", ("垂直内边距", "Vertical Padding"), NONE,
                    Kind::Number { least: 0.0, most: 64.0, step: 2.0, unit: ("px", "px") }),
            ] },
            Part { title: ("光标", "Cursor"), rows: &[
                row("terminalCursorStyle", ("形状", "Shape"), ("程序自己设过的除外", "Unless a program sets its own"), Kind::Choice(&[
                    ("block", ("方块", "Block")), ("bar", ("竖线", "Bar")), ("underline", ("下划线", "Underline")),
                ])),
                row("terminalCursorBlink", ("闪烁", "Blink"), NONE, Kind::Switch),
            ] },
            Part { title: ("鼠标和键盘", "Mouse and Keyboard"), rows: &[
                row("terminalClipboardOnSelect", ("选中就复制", "Copy on Select"), NONE, Kind::Switch),
                row("terminalCopyTrimsGutter", ("复制时去除缩进", "Trim Indentation on Copy"),
                    ("仅移除所有选中行共有的行首空格", "Remove only the leading spaces shared by all selected lines"), Kind::Switch),
                row("primarySelectionMiddleClickPaste", ("单击鼠标中键从所选内容粘贴", "Middle-Click Paste from Selection"),
                    ("粘贴应用内最近选中的终端文字", "Paste from the private selection buffer"), Kind::Switch),
                row("terminalRightClickToPaste", ("右键直接粘贴", "Paste with the Right Button"),
                    ("按住 Control 点击才出菜单", "Hold Control for the menu"), Kind::Switch),
                row("terminalFocusFollowsMouse", ("焦点跟随鼠标", "Focus Follows Mouse"),
                    ("鼠标悬停在终端窗格上即激活它", "Hovering a terminal pane activates it without clicking"), Kind::Switch),
                row("terminalMouseHideWhileTyping", ("打字时隐藏鼠标", "Hide Mouse While Typing"), NONE, Kind::Switch),
                row("terminalScrollOnUserInput", ("输入时滚动到底部", "Scroll to Bottom on Input"),
                    ("输入或粘贴时跳转到最新输出", "Jump to the latest output when you type or paste"), Kind::Switch),
                row("terminalScrollSensitivity", ("滚动速度", "Scrolling Speed"), NONE,
                    Kind::Number { least: 0.25, most: 4.0, step: 0.25, unit: ("倍", "×") }),
                row("terminalFastScrollSensitivity", ("快速滚动速度", "Fast Scroll Speed"),
                    ("按住 Option 或 Shift 滚动时的额外倍数", "Extra multiplier while scrolling with Option or Shift"),
                    Kind::Number { least: 1.0, most: 10.0, step: 0.5, unit: ("倍", "×") }),
                row("terminalTuiScrollSensitivity", ("全屏应用滚轮速度", "TUI Scroll Speed"),
                    ("面向全屏终端应用的滚轮报告倍数", "Discrete wheel reports for full-screen terminal apps"),
                    Kind::Number { least: 1.0, most: 10.0, step: 1.0, unit: ("倍", "×") }),
                row("terminalMacOptionAsAlt", ("Option 键当作 Meta", "Option as Meta"),
                    ("用于 Alt+B 这类快捷键；关掉时用来输入 å、∑ 等符号", "For shortcuts such as Alt+B. Without it Option types å, ∑ and the like"), Kind::Choice(&[
                    ("auto", ("关", "Off")), ("true", ("两边都是", "Both")), ("left", ("左边", "Left")), ("right", ("右边", "Right")),
                ])),
                row("terminalJISYenToBackslash", ("JIS 日元 (¥) 至反斜杠 (\\)", "JIS Yen (¥) to Backslash (\\)"),
                    ("按 ¥ 键时发送反斜杠", "Pressing the ¥ key sends a backslash instead"), Kind::Switch),
                row("terminalWordSeparator", ("单词分隔符", "Word Separators"),
                    ("双击选词时用于分隔单词的字符", "Characters that separate words when double-clicking"), Kind::Text((" ()[]{}',\"`", " ()[]{}',\"`"))),
                row("terminalAllowOsc52Clipboard", ("允许程序写剪贴板", "Programs May Use the Clipboard"),
                    ("远程主机上的程序也能用（OSC 52）", "Also those on remote hosts (OSC 52)"), Kind::Switch),
                row("terminalShortcutPolicy", ("快捷键冲突时", "When a Shortcut Is Wanted by Both"), NONE, Kind::Choice(&[
                    ("gugugaga-first", ("咕咕嘎嘎优先", "This App First")), ("terminal-first", ("终端优先", "The Terminal First")),
                ])),
            ] },
            Part { title: ("新终端", "New Terminals"), rows: &[
                row("terminalDroppedImagesPreview", ("窗格标题栏图片预览", "Image Previews in Pane Headers"),
                    ("显示近期粘贴或拖入的本地图片", "Show recent local images you paste or drop"), Kind::Switch),
                row("terminalDefaultShell", ("Shell", "Shell"), ("留空就用系统的", "Empty means the system's own"), Kind::Text(("系统 shell", "System shell"))),
                row("terminalScrollbackRows", ("保留多少行", "Lines Kept"), ("越多越占内存", "More lines take more memory"), Kind::Choice(&[
                    ("1000", ("1000", "1,000")), ("5000", ("5000", "5,000")), ("10000", ("1 万", "10,000")),
                    ("25000", ("2.5 万", "25,000")), ("50000", ("5 万", "50,000")),
                ])),
            ] },
            Part { title: ("文件与 URL 链接点击", "File and URL Link Clicks"), rows: &[
                row(
                    "terminalLinkClickBehavior",
                    ("单击", "Plain Click"),
                    ("选择终端和聊天中点击链接时的操作。⌘+点击始终直接打开", "Choose what a click does in terminals and chats. ⌘-click always opens directly"),
                    Kind::Choice(&[
                        ("actions", ("显示操作", "Show actions")),
                        ("open", ("打开链接", "Open link")),
                        ("none", ("文件需要 ⌘+点击", "Require ⌘-click for files")),
                    ]),
                ),
                row(
                    "terminalUrlMiddleClickBehavior",
                    ("中键单击", "Middle Click"),
                    ("选择鼠标滚轮单击终端网址时的操作", "Choose what a middle-click does on a detected terminal URL"),
                    Kind::Choice(&[
                        ("open", ("打开链接", "Open link")),
                        ("actions", ("显示操作", "Show actions")),
                        ("none", ("使用默认行为", "Use default behavior")),
                    ]),
                ),
            ] },
        ],
    },
    Sheet {
        page: Page::Editor, symbol: "doc.text", title: ("编辑器和差异", "Editor and Diffs"), words: "editor diff",
        parts: &[
            Part { title: ("编辑", "Editing"), rows: &[
                row("editorFontFamily", ("字体", "Font"), NONE, Kind::Font),
                row("editorFontSize", ("字号", "Size"), NONE, Kind::Number { least: 9.0, most: 28.0, step: 1.0, unit: ("点", "pt") }),
                row("editorWordWrap", ("自动换行", "Wrap Lines"), NONE, Kind::Switch),
                row("editorKeybindings", ("按键模式", "Keybindings"), ("开启 Vim 模式后支持常用普通/可视/命令操作", "Enable modal Vim editing"), Kind::Choice(&[
                    ("default", ("默认", "Default")), ("vim", ("Vim", "Vim")),
                ])),
                row("editorMinimapEnabled", ("小地图", "Minimap"), ("在编辑器右侧显示代码缩略图", "Show a compact code overview on the right"), Kind::Switch),
                row("editorInlineBlame", ("行内 Git Blame", "Inline Git Blame"), ("在光标所在行末显示最近提交者与摘要", "Show commit author and summary at the end of the active line"), Kind::Switch),
                row("editorHighlightAmbiguousCharacters", ("高亮易混淆字符", "Highlight Ambiguous Characters"), ("标记不可见或形近 Unicode 字符", "Box invisible or lookalike Unicode characters"), Kind::Switch),
                row("editorAutoSave", ("自动保存", "Save Automatically"), ("停下来片刻后保存", "A moment after you stop typing"), Kind::Switch),
                row_when(("editorAutoSave", &["true"]), "editorAutoSaveDelayMs", ("停多久才保存", "Save After"), NONE,
                    Kind::Number { least: 200.0, most: 10_000.0, step: 100.0, unit: ("毫秒", "ms") }),
                row("editorInsertFinalNewline", ("保存时在末尾补换行", "End Files with a New Line"), NONE, Kind::Switch),
                row("editorFormatOnSave", ("保存时格式化", "Format When Saving"),
                    ("用项目自己的命令，在那个项目的设置里写", "With the project's own command, which its settings name"), Kind::Switch),
                row("editorEndOfLine", ("新文件的换行符", "Line Ends of New Files"), NONE, Kind::Choice(&[
                    ("auto", ("跟随系统", "As the System")), ("lf", ("LF", "LF")), ("crlf", ("CRLF", "CRLF")),
                ])),
            ] },
            Part { title: ("查看", "Reading"), rows: &[
                row("markdownDefaultViewMode", ("打开 Markdown 时", "Markdown Files Open"), NONE, Kind::Choice(&[
                    ("rich", ("显示排好的样子", "As They Read")), ("source", ("显示源码", "As Source")),
                ])),
                row("diffDefaultView", ("差异", "Diffs"), NONE, Kind::Choice(&[
                    ("inline", ("上下", "Inline")), ("side-by-side", ("左右并排", "Side by Side")),
                ])),
                row("diffCollapseUnchangedRegions", ("差异里收起没变化的行", "Hide Unchanged Lines in Diffs"), NONE, Kind::Switch),
                row("diffWordWrap", ("左右并排时长行换行", "Wrap Lines Side by Side"), NONE, Kind::Switch),
                row("combinedDiffFileTreeVisibleByDefault", ("看所有改动时列出文件", "List the Files Beside All Changes"), NONE, Kind::Switch),
            ] },
        ],
    },
    Sheet {
        page: Page::Git, symbol: "arrow.triangle.branch", title: ("Git 和 PR", "Git and Pull Requests"),
        words: "提交说明 commit message ai 模型 model 分支 branch",
        parts: &[
            Part { title: ("分支", "Branches"), rows: &[
                row("branchPrefix", ("新分支的前缀", "Prefix of New Branches"), NONE, Kind::Choice(&[
                    ("git-username", ("Git 用户名", "Git User Name")), ("custom", ("自定义", "Custom")), ("none", ("不加", "None")),
                ])),
                row_when(("branchPrefix", &["custom"]), "branchPrefixCustom", ("前缀", "Prefix"), NONE, Kind::Text(("例如 feature", "Such as feature"))),
                row("autoRenameBranchFromWork", ("按任务给分支改名", "Name Branches After the Work"),
                    ("只改自动起的名字；推送过的和你起的不动", "Only names made up by the app. Those pushed or chosen by you stay"), Kind::Switch),
            ] },
            Part { title: ("显示", "Display"), rows: &[
                row("sourceControlViewMode", ("改动列表", "Changed Files"), NONE, Kind::Choice(&[
                    ("list", ("一长列", "One List")), ("tree", ("按文件夹", "By Folder")),
                ])),
                row("prAutoRefresh", ("自动刷新 PR 和检查", "Refresh Pull Requests"), ("刷新会用掉 GitHub 的请求额度", "This uses up requests to GitHub"), Kind::Choice(&[
                    ("default", ("自动", "Automatic")), ("reduced", ("少一些", "Less Often")), ("off", ("手动", "By Hand")),
                ])),
            ] },
            Part { title: ("创建 PR 时", "Creating a Pull Request"), rows: &[
                row("sourceControlAi.prCreationDefaults.draft", ("先建成草稿", "Begin as a Draft"), NONE, Kind::Switch),
                row("sourceControlAi.prCreationDefaults.generateDetailsOnOpen", ("让 AI 先写标题和说明", "Let AI Write Title and Description First"),
                    ("打开表单时写一次，之后随便改", "Once when the form opens. Change them as you like"), Kind::Switch),
                row("sourceControlAi.prCreationDefaults.openAfterCreate", ("建好后在浏览器里打开", "Open It in the Browser Afterwards"), NONE, Kind::Switch),
            ] },
        ],
    },
    Sheet { page: Page::Cleanup, symbol: "externaldrive", title: ("清理和空间", "Cleanup and Space"), words: "删除工作区 磁盘 disk delete", parts: &[] },
    Sheet {
        page: Page::Notices, symbol: "bell", title: ("通知", "Notifications"), words: "声音 sound 提醒",
        parts: &[
            Part { title: NONE, rows: &[
                row("notifications.enabled", ("发通知", "Send Notifications"), NONE, Kind::Switch),
                row_when(ON, "notifications.agentTaskComplete", ("Agent 做完了", "An Agent Is Done"), NONE, Kind::Switch),
                row_when(ON, "notifications.agentNeedsInput", ("Agent 在等你", "An Agent Waits for You"), ("要批准，或有问题要问", "It asks for approval, or something else"), Kind::Switch),
                row_when(ON, "notifications.terminalBell", ("终端响铃", "A Bell Rings in a Terminal"), NONE, Kind::Switch),
                row_when(ON, "notifications.suppressWhenFocused", ("正看着的不提醒", "Not About What You Look At"), NONE, Kind::Switch),
                row_when(ON, "notifications.customSoundId", ("声音", "Sound"), NONE, Kind::Choice(&[
                    ("system", ("系统声音", "System Sound")), ("none", ("没有", "None")),
                ])),
                row("notifications.dockUnreadBadge", ("在程序坞图标上显示未读数", "Unread Count on the Dock Icon"), NONE, Kind::Switch),
            ] },
        ],
    },
    Sheet { page: Page::Keys, symbol: "keyboard", title: ("快捷键", "Shortcuts"), words: "keybindings.json keyboard", parts: &[] },
    Sheet {
        page: Page::Plugins, symbol: "puzzlepiece.extension", title: ("插件", "Plugins"), words: "主题 语法 theme syntax marketplace",
        parts: &[],
    },
    Sheet {
        page: Page::Rights, symbol: "lock.shield", title: ("系统权限", "System Permissions"),
        words: "麦克风 屏幕录制 辅助功能 完全磁盘 microphone screen accessibility disk privacy 隐私", parts: &[],
    },
];

const ON: (&str, &[&str]) = ("notifications.enabled", &["true"]);

pub fn sheet(page: Page) -> &'static Sheet {
    let found = SHEETS.iter().find(|it| it.page == page);
    found.unwrap_or(&SHEETS[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn every_setting_is_known_to_the_backend() {
        let all: Value =
            serde_json::from_str(include_str!("../../backend/defaults/settings.json")).unwrap();
        for setting in SHEETS.iter().flat_map(|it| it.parts).flat_map(|it| it.rows) {
            // These two are worked out, or were never given a default.
            if matches!(setting.key, "workspaceDir" | "editorFontSize") {
                continue;
            }
            let usual = setting.key.split('.').fold(&all, |at, part| &at[part]);
            assert!(!usual.is_null(), "{} has no default", setting.key);
            match setting.kind {
                Kind::Switch | Kind::Reversed => assert!(usual.is_boolean(), "{}", setting.key),
                Kind::Number { least, most, .. } => {
                    let usual = usual.as_f64().unwrap();
                    assert!((least..=most).contains(&usual), "{}", setting.key);
                }
                Kind::Choice(all) => {
                    let usual = super::super::written(usual);
                    assert!(
                        all.iter().any(|it| it.0 == usual),
                        "{} is {usual}",
                        setting.key
                    );
                }
                Kind::Text(_) | Kind::Font | Kind::Folder => assert!(usual.is_string()),
            }
        }
        let listed: Vec<Page> = GROUPS.iter().flat_map(|it| it.1).copied().collect();
        assert!(SHEETS.iter().all(|it| listed.contains(&it.page)));
        assert_eq!(SHEETS.len(), listed.len());
    }
}
