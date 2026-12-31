//! Where pages of the web open: in the browser of this app beside what the user does, or in the one they
//! use otherwise.

use gugugaga_kit::editor::Spot;
use gugugaga_kit::menu::Item;
use serde_json::json;

use super::files::Opening as FileOpening;
use super::parts::item;
use super::settings::Page as SettingsPage;
use super::viewer::is_picture;
use super::{Desk, Mode};

/// A link target that has already been resolved to a web URL, local/remote file, or terminal handle.
#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedLink {
    Web(String),
    File {
        path: String,
        spot: Option<Spot>,
        is_dir: bool,
        workspace: Option<String>,
        remote_host: Option<String>,
    },
    Terminal(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkGesture {
    Plain,
    Command,
    ShiftCommand,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSource {
    Terminal,
    Chat,
}

impl Desk {
    /// Opens a web page in the user's system browser.
    pub(super) fn open_url(&mut self, url: &str) {
        self.open_url_outside(url);
    }

    pub(super) fn open_url_outside(&self, url: &str) {
        self.client.tell("shell:openUrl", json!(url));
    }

    /// Resolves a file path into a `ResolvedLink::File`, classifying folders, workspaces, and HTML files.
    pub(super) fn resolve_file_link(
        &self,
        path: String,
        spot: Option<Spot>,
        remote_host: Option<String>,
    ) -> ResolvedLink {
        let trimmed = path.trim_end_matches('/');
        let workspace = self
            .spaces
            .values()
            .flatten()
            .find(|s| s.path.trim_end_matches('/') == trimmed)
            .map(|s| s.id.clone());
        let is_dir = path.ends_with('/')
            || workspace.is_some()
            || (remote_host.is_none() && std::path::Path::new(&path).is_dir());
        ResolvedLink::File {
            path,
            spot,
            is_dir,
            workspace,
            remote_host,
        }
    }

    /// Handles a click on a resolved link according to settings, modifiers, and source (terminal vs chat).
    pub(super) fn click_resolved_link(
        &mut self,
        link: ResolvedLink,
        gesture: LinkGesture,
        source: LinkSource,
        menu_anchor: Option<(gugugaga_kit::platform::View, f64, f64)>,
    ) -> bool {
        self.close_link_peek();
        if let ResolvedLink::Terminal(handle) = link {
            self.client
                .call("terminal.focus", json!({ "terminal": handle }), |_, _| {});
            return true;
        }
        let is_web = match &link {
            ResolvedLink::Web(_) => true,
            ResolvedLink::File {
                path,
                remote_host: None,
                is_dir: false,
                ..
            } => {
                let low = path.to_lowercase();
                low.ends_with(".html") || low.ends_with(".htm")
            }
            _ => false,
        };
        let plain_mode = if self.settings["terminalLinkActionPopoverEnabled"] == false {
            "none"
        } else {
            self.settings["terminalLinkClickBehavior"]
                .as_str()
                .unwrap_or("actions")
        };
        let mid_mode = self.settings["terminalUrlMiddleClickBehavior"]
            .as_str()
            .unwrap_or("open");

        let action = match gesture {
            LinkGesture::Command => "open",
            LinkGesture::ShiftCommand => "alternate",
            LinkGesture::Middle => match mid_mode {
                "actions" => "actions",
                "none" => return false,
                _ => "open",
            },
            LinkGesture::Plain => match plain_mode {
                "open" => "open",
                "none" if source == LinkSource::Chat && is_web => "open",
                "none" => return false,
                _ => "actions",
            },
        };

        match action {
            "actions" => {
                let items = self.link_action_menu(&link);
                if let Some((view, x, y)) = menu_anchor {
                    self.outside.push(Box::new(move || {
                        gugugaga_kit::menu::open(&items, &view, x, y);
                    }));
                } else {
                    self.open_link_menu_at_pointer(items);
                }
                true
            }
            "alternate" => {
                self.open_resolved_link(&link, true, false);
                true
            }
            _ => {
                self.open_resolved_link(&link, false, false);
                true
            }
        }
    }

    fn open_link_menu_at_pointer(&mut self, items: Vec<Item>) {
        let Some((content, x, y)) = self.window.pointer_in_content() else {
            return;
        };
        self.outside.push(Box::new(move || {
            gugugaga_kit::menu::open(&items, &content, x, y);
        }));
    }

    /// Opens a resolved link directly (`alternate` = Shift+Cmd default app / opposite browser;
    /// `in_current_group` = Open in new tab instead of beside group).
    pub(super) fn open_resolved_link(
        &mut self,
        link: &ResolvedLink,
        alternate: bool,
        in_current_group: bool,
    ) {
        match link {
            ResolvedLink::Terminal(handle) => {
                self.client
                    .call("terminal.focus", json!({ "terminal": handle }), |_, _| {});
            }
            ResolvedLink::Web(url) => self.open_url_outside(url),
            ResolvedLink::File {
                path,
                spot,
                is_dir,
                workspace,
                remote_host,
            } => {
                if let Some(ws) = workspace {
                    if alternate {
                        self.client.tell("shell:openInFileManager", json!(path));
                    } else {
                        self.enter_workspace(ws);
                    }
                    return;
                }
                if *is_dir {
                    if let Some(ws) = self.space_at(path) {
                        if self.workspace.as_deref() != Some(&ws) {
                            self.enter_workspace(&ws);
                        }
                        self.show_in_tree(path);
                    } else if remote_host.is_none() {
                        self.client.tell("shell:openPath", json!(path));
                    } else {
                        let msg = if self.chinese {
                            format!("这台计算机无法打开文件夹 {path}")
                        } else {
                            format!("This computer can't open the folder {path}")
                        };
                        self.complain(msg);
                    }
                    return;
                }
                if alternate && remote_host.is_none() {
                    self.client.tell("shell:openPath", json!(path));
                    return;
                }
                let low = path.to_lowercase();
                if remote_host.is_none() && (low.ends_with(".html") || low.ends_with(".htm")) {
                    let url = format!("file://{path}");
                    return self.open_resolved_link(
                        &ResolvedLink::Web(url),
                        alternate,
                        in_current_group,
                    );
                }
                if remote_host.is_none() && is_picture(path) && spot.is_none() {
                    return self.view_picture(path, vec![path.clone()], None);
                }
                if self.mode == Mode::Chat {
                    if let Some(cid) = self.active_chat.clone() {
                        if self.chat_home(&cid).is_some() {
                            self.promote_global_chat_to_workspace(
                                &cid,
                                Some((
                                    path.clone(),
                                    FileOpening {
                                        spot: *spot,
                                        ..FileOpening::default()
                                    },
                                )),
                            );
                            return;
                        }
                    }
                }
                if self.mode != Mode::Workspace {
                    if let Some(ws) = self.space_at(path) {
                        self.enter_workspace(&ws);
                    } else if remote_host.is_none() {
                        return self.client.tell("shell:openPath", json!(path));
                    }
                }
                let place = if in_current_group {
                    (
                        self.workspace
                            .as_deref()
                            .and_then(|ws| self.current_group(ws)),
                        None,
                    )
                } else {
                    self.beside_group_place()
                };
                self.open_document(
                    path,
                    FileOpening {
                        place,
                        spot: *spot,
                        ..FileOpening::default()
                    },
                );
            }
        }
    }

    fn beside_group_place(&self) -> super::tabs::Place {
        let Some(ws) = self.workspace.as_deref() else {
            return (None, None);
        };
        let Some(room) = self.rooms.get(ws) else {
            return (None, None);
        };
        let Some(own) = self.current_group(ws) else {
            return (None, None);
        };
        let beside = room
            .groups
            .iter()
            .map(|g| &g.0)
            .find(|g| **g != own)
            .cloned();
        (beside.or(Some(own)), None)
    }

    /// Shared context/action menu for links in terminals and chats.
    pub(super) fn link_action_menu(&self, link: &ResolvedLink) -> Vec<Item> {
        let mut items = Vec::new();
        match link {
            ResolvedLink::Terminal(handle) => {
                let h = handle.clone();
                items.push(Item::Heading(handle.clone()));
                items.push(
                    item(self.say("聚焦终端", "Focus Terminal"), move |desk| {
                        desk.open_resolved_link(&ResolvedLink::Terminal(h.clone()), false, false);
                    })
                    .symbol("terminal")
                    .into(),
                );
            }
            ResolvedLink::Web(url) => {
                let short = truncate_middle(url, 56);
                items.push(Item::Heading(short));
                if url.starts_with("mailto:") {
                    let u = url.clone();
                    items.push(
                        item(self.say("打开链接", "Open link"), move |desk| {
                            desk.open_url_outside(&u);
                        })
                        .symbol("envelope")
                        .into(),
                    );
                } else {
                    let u = url.clone();
                    items.push(
                        item(
                            self.say("在浏览器中打开", "Open in Browser"),
                            move |desk| {
                                desk.open_url_outside(&u);
                            },
                        )
                        .symbol("safari")
                        .into(),
                    );
                }
                let copy_url = url.clone();
                items.push(Item::Line);
                items.push(
                    item(self.say("复制链接", "Copy link"), move |desk| {
                        gugugaga_kit::clipboard::write(&copy_url);
                        let msg = desk.say("已复制", "Copied").to_owned();
                        desk.tell(msg, None);
                    })
                    .symbol("doc.on.doc")
                    .into(),
                );
            }
            ResolvedLink::File {
                path,
                is_dir,
                workspace,
                remote_host,
                ..
            } => {
                items.push(Item::Heading(truncate_middle(path, 56)));
                let l_open = link.clone();
                let open_label = if workspace.is_some() {
                    self.say("切换工作区", "Switch workspace")
                } else if *is_dir {
                    self.say("打开文件夹", "Open folder")
                } else {
                    self.say("打开文件", "Open file")
                };
                items.push(
                    item(open_label, move |desk| {
                        desk.open_resolved_link(&l_open, false, false);
                    })
                    .symbol(if *is_dir { "folder" } else { "doc.text" })
                    .into(),
                );
                if remote_host.is_none() {
                    let l_alt = link.clone();
                    let alt_label = if workspace.is_some() {
                        self.reveal_in_files()
                    } else {
                        self.say("用默认应用打开", "Open with default app")
                    };
                    items.push(
                        item(alt_label, move |desk| {
                            desk.open_resolved_link(&l_alt, true, false);
                        })
                        .symbol("arrow.up.forward.app")
                        .into(),
                    );
                }
                if !*is_dir && workspace.is_none() {
                    let l_tab = link.clone();
                    items.push(
                        item(
                            self.say("在新标签页中打开", "Open in new tab"),
                            move |desk| {
                                desk.open_resolved_link(&l_tab, false, true);
                            },
                        )
                        .symbol("plus.square")
                        .into(),
                    );
                }
                if remote_host.is_none() && workspace.is_none() {
                    let p_reveal = path.clone();
                    items.push(
                        item(self.reveal_in_files(), move |desk| {
                            desk.client.tell("shell:openInFileManager", json!(p_reveal));
                        })
                        .symbol("folder")
                        .into(),
                    );
                }
                let p_copy = path.clone();
                items.push(Item::Line);
                items.push(
                    item(
                        self.say("复制文件路径", "Copy file path"),
                        move |desk| {
                            gugugaga_kit::clipboard::write(&p_copy);
                            let msg = desk.say("已复制", "Copied").to_owned();
                            desk.tell(msg, None);
                        },
                    )
                    .symbol("doc.on.doc")
                    .into(),
                );
            }
        }
        items.push(Item::Line);
        items.push(
            item(
                self.say("终端链接设置", "Terminal link settings"),
                |desk| desk.open_settings(SettingsPage::Terminal),
            )
            .symbol("gearshape")
            .into(),
        );
        items
    }
}

fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let head = max_chars / 2;
    let tail = max_chars.saturating_sub(head + 1);
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}
