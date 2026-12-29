//! The skills agents find on this computer and in the current project.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::written;
use crate::backend::now;
use crate::desk::agents;
use crate::desk::chat::page::moment;
use crate::desk::parts::*;
use crate::desk::Desk;

/// Stands for folders that belong to no agent, which several read.
const SHARED: &str = "";

#[derive(Default)]
pub struct SkillsState {
    all: Vec<Value>,
    sources: Vec<Value>,
    known: bool,
    query: String,
    /// Only what this agent reads.
    agent: Option<String>,
    /// The one that is shown whole.
    open: Option<String>,
    shows_folders: bool,
}

impl SkillsState {
    /// Which agent each folder belongs to.
    fn owners(&self) -> HashMap<&str, &str> {
        let all = self.sources.iter();
        all.filter_map(|it| Some((it["path"].as_str()?, it["owner"].as_str().unwrap_or(SHARED))))
            .collect()
    }

    /// How many skills are in a folder. One that is linked into several counts in each.
    fn count_in(&self, folder: &str) -> usize {
        let all = self.all.iter();
        all.filter(|it| roots(it).contains(&folder)).count()
    }
}

/// The folders a skill was found in.
fn roots(skill: &Value) -> Vec<&str> {
    let all = skill["rootPaths"].as_array().into_iter().flatten();
    let all: Vec<&str> = all.filter_map(Value::as_str).collect();
    if all.is_empty() {
        skill["rootPath"].as_str().into_iter().collect()
    } else {
        all
    }
}

/// The agents that have a skill in a folder of theirs.
fn owners_of<'a>(skill: &Value, owners: &HashMap<&str, &'a str>) -> Vec<&'a str> {
    let mut all: Vec<&str> = roots(skill)
        .iter()
        .filter_map(|it| owners.get(it).copied())
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

impl Desk {
    pub(super) fn load_skills(&mut self) {
        let folder = self.here().map(|it| it.folder);
        let request = json!({ "cwd": folder });
        self.client
            .ask("skills:discover", vec![request], |desk, told| {
                let told = told.unwrap_or_default();
                let own = &mut desk.settings_view.skills;
                own.all = told["skills"].as_array().cloned().unwrap_or_default();
                own.sources = told["sources"].as_array().cloned().unwrap_or_default();
                own.known = true;
            });
    }

    fn name_of_owner(&self, owner: &str) -> String {
        if owner == SHARED {
            self.say("共享的（.agents）", "Shared (.agents)").into()
        } else {
            agents::name(owner)
        }
    }

    /// Only shows what one agent reads.
    fn owner_chooser(&self) -> Option<Element> {
        let own = &self.settings_view.skills;
        let owners = own.owners();
        let mut counts: Vec<(String, usize)> = Vec::new();
        for owner in own.all.iter().flat_map(|it| owners_of(it, &owners)) {
            match counts.iter_mut().find(|it| it.0 == owner) {
                Some(known) => known.1 += 1,
                None => counts.push((owner.to_owned(), 1)),
            }
        }
        if counts.len() < 2 && own.agent.is_none() {
            return None;
        }
        counts.sort_by_key(|it| (std::cmp::Reverse(it.1), self.name_of_owner(&it.0)));
        let theme = &self.theme;
        let any = self.say("所有智能体", "All Agents");
        let shown = own.agent.as_ref();
        let shown = shown.map_or_else(|| any.to_owned(), |it| self.name_of_owner(it));
        let shown = words(shown, 12.5, theme.foreground).shrink();
        let items = menu(move |desk| {
            let chosen = desk.settings_view.skills.agent.clone();
            let one = |title: String, agent: Option<String>| -> Item {
                let is_it = chosen == agent;
                let choose = item(title, move |desk| {
                    desk.settings_view.skills.agent.clone_from(&agent);
                });
                choose.checked(is_it).into()
            };
            let mut items = vec![one(any.into(), None), Item::Line];
            items.extend(counts.iter().map(|(owner, count)| {
                let title = format!("{}  {count}", desk.name_of_owner(owner));
                one(title, Some(owner.clone()))
            }));
            items
        });
        let title = self.say("按智能体筛选", "Filter by agent");
        Some(chooser(theme, title, vec![shown], items))
    }

    pub(super) fn skill_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let own = &self.settings_view.skills;
        let about = self.say(
            "技能是带 SKILL.md 的文件夹，Agent 需要时会自己读。放进技能文件夹就会出现在这里。",
            "Skills are folders with a SKILL.md that agents read when they need it. Put one into a skill folder and it shows up here.",
        );
        let mut search = typed(theme, &own.query, self.say("搜索技能", "Search skills"));
        search.changed = Some(hears(|desk: &mut Self, text| {
            desk.settings_view.skills.query = text
        }));
        let search = boxed(theme, field(search).name("skill search")).width(240.0);
        let mut head = vec![search];
        head.extend(self.owner_chooser());
        head.push(space());
        let there = own.sources.iter().filter(|it| it["exists"] == true).count();
        if there > 0 {
            let title = if self.chinese {
                format!("{there} 个技能文件夹")
            } else {
                format!("{there} Skill Folders")
            };
            let turn = on(|desk: &mut Self| {
                let own = &mut desk.settings_view.skills;
                own.shows_folders = !own.shows_folders;
            });
            let kind = if own.shows_folders {
                Kind::Secondary
            } else {
                Kind::Quiet
            };
            head.push(button(theme, &title, kind, turn).name("skill folders"));
        }
        let hint = self.say("重新读取", "Read again");
        head.push(symbol(
            theme,
            "arrow.clockwise",
            hint,
            on(Self::load_skills),
        ));
        let mut parts = vec![words(about, 12.5, quiet).lines(3), row(head).gap(8.0)];
        if own.shows_folders {
            parts.push(self.folders_part());
        }
        let query = own.query.trim().to_lowercase();
        let owners = own.owners();
        let fits = |it: &&Value| {
            let theirs = owners_of(it, &owners);
            if let Some(agent) = &own.agent {
                if !theirs.contains(&agent.as_str()) {
                    return false;
                }
            }
            let names: Vec<String> = theirs.iter().map(|it| self.name_of_owner(it)).collect();
            let text = [
                written(&it["name"]),
                written(&it["description"]),
                written(&it["sourceLabel"]),
                names.join(" "),
            ];
            let text = text.join(" ").to_lowercase();
            query.split_whitespace().all(|word| text.contains(word))
        };
        let mut shown_any = false;
        for (kind, title) in [
            ("repo", self.say("当前项目", "This Project")),
            ("home", self.say("这台电脑", "This Computer")),
        ] {
            let all = own.all.iter().filter(|it| it["sourceKind"] == kind);
            let rows = all.filter(fits).map(|it| self.skill_row(it, &owners));
            let rows: Vec<Element> = rows.collect();
            if !rows.is_empty() {
                shown_any = true;
                parts.push(self.settings_part(&format!("{title}  {}", rows.len()), rows));
            }
        }
        if !shown_any {
            let is_narrowed = !query.is_empty() || own.agent.is_some();
            let none = match (own.known, is_narrowed) {
                (false, _) => self.say("正在找…", "Looking…"),
                (true, false) => self.say("还没有技能", "No skills yet"),
                (true, true) => self.say("没有找到", "Nothing found"),
            };
            let mut line = vec![words(none, 13.0, quiet)];
            if own.known && is_narrowed {
                let clear = on(|desk: &mut Self| {
                    let own = &mut desk.settings_view.skills;
                    own.query.clear();
                    own.agent = None;
                });
                let title = self.say("清除筛选", "Clear Filters");
                line.push(button(theme, title, Kind::Secondary, clear).height(26.0));
            }
            line.push(space());
            parts.push(row(line).gap(10.0));
        }
        parts
    }

    /// Where skills are looked for, and how many are in each. Those that are not there come last.
    fn folders_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.skills;
        let mut all: Vec<&Value> = own.sources.iter().collect();
        all.sort_by_key(|it| it["exists"] != true);
        let rows = all.into_iter().map(|source| {
            let path = written(&source["path"]);
            let exists = source["exists"] == true;
            let count = own.count_in(&path);
            let told = match (exists, self.chinese) {
                (true, true) => format!("{count} 个"),
                (true, false) => count.to_string(),
                (false, _) => self.say("还没有这个文件夹", "Not created yet").into(),
            };
            let (copied, shown) = (path.clone(), path.clone());
            let copy = on(move |desk: &mut Self| desk.copy_path(&copied));
            let mut controls = vec![words(told, 11.5, theme.muted_foreground)];
            let hint = self.say("复制路径", "Copy path");
            controls.push(symbol(theme, "doc.on.doc", hint, copy));
            if exists {
                let show = on(move |desk: &mut Self| {
                    let show = "shell:openInFileManager";
                    desk.client.tell(show, json!(shown));
                });
                let hint = self.say("在访达中显示", "Reveal in Finder");
                controls.push(symbol(theme, "folder", hint, show));
            }
            let label = written(&source["label"]);
            self.settings_row(&label, &self.short_path(&path), controls)
        });
        let title = self.say("技能文件夹", "Skill Folders");
        self.settings_part(title, rows.collect())
    }

    fn copy_path(&mut self, path: &str) {
        gugugaga_kit::clipboard::write(path);
        let said = self.say("已复制路径", "Path copied");
        self.tell(said.into(), None);
    }

    /// What is known of a skill in one line, and all of it once it is clicked.
    fn skill_row(&self, skill: &Value, owners: &HashMap<&str, &str>) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let (name, file) = (written(&skill["name"]), written(&skill["skillFilePath"]));
        let id = written(&skill["id"]);
        let is_open = self.settings_view.skills.open.as_ref() == Some(&id);
        let about = written(&skill["description"]);
        let about = if about.is_empty() {
            self.say("没有说明", "No description").to_owned()
        } else {
            about
        };
        let theirs = owners_of(skill, owners);
        let theirs: Vec<String> = theirs.iter().map(|it| self.name_of_owner(it)).collect();
        let theirs = theirs.join(self.say("、", ", "));
        let changed = skill["updatedAt"].as_u64();
        let changed = changed.map(|it| moment(self.chinese, it, now()));
        let mut said = vec![
            words(&name, 13.0, theme.foreground).medium(),
            words(&about, 12.0, quiet).lines(if is_open { 0 } else { 1 }),
        ];
        if is_open {
            let facts = [
                (self.say("智能体", "Agents"), theirs.clone()),
                (
                    self.say("改过", "Changed"),
                    changed.clone().unwrap_or_default(),
                ),
                (self.say("文件", "File"), self.short_path(&file)),
            ];
            let facts = facts.into_iter().filter(|it| !it.1.is_empty());
            said.extend(facts.map(|(name, value)| {
                row([
                    words(name, 12.0, quiet).width(56.0),
                    words(value, 12.0, theme.foreground).lines(3).grow(),
                ])
            }));
        }
        let own = id.clone();
        let turn = on(move |desk: &mut Self| {
            let open = &mut desk.settings_view.skills.open;
            *open = Some(own.clone()).filter(|it| open.as_ref() != Some(it));
        });
        let mut end = Vec::new();
        if !is_open {
            let short: Vec<String> = [Some(theirs), changed].into_iter().flatten().collect();
            let short = short.join("  ·  ");
            end.push(words(short, 11.5, quiet));
        }
        let hint = format!("{} {name}", self.say("更多操作", "More"));
        let more = row([icon("ellipsis", 14.0, quiet)])
            .name(hint.clone())
            .hint(hint)
            .justify(Align::Center)
            .size(26.0, 26.0)
            .radius(6.0)
            .hover(theme.accent);
        let items = {
            let file = file.clone();
            menu(move |desk| desk.menu_of_skill(&file))
        };
        end.push(more.opens(items.clone()));
        row([
            column(said)
                .gap(4.0)
                .grow()
                .name(format!("skill {name}"))
                .on_click(turn),
            row(end).gap(8.0),
        ])
        .align(if is_open { Align::Start } else { Align::Center })
        .key(format!("skill {id}"))
        .name(format!("row {name}"))
        .gap(16.0)
        .min_height(44.0)
        .pad(9.0, 14.0, 9.0, 14.0)
        .on_menu(items)
    }

    fn menu_of_skill(&self, file: &str) -> Vec<Item> {
        let (read, shown, copied) = (file.to_owned(), file.to_owned(), file.to_owned());
        vec![
            item(self.say("打开 SKILL.md", "Open SKILL.md"), move |desk| {
                desk.open_with_its_program(&read);
            })
            .symbol("doc.text")
            .into(),
            item(
                self.say("在访达中显示", "Reveal in Finder"),
                move |desk| {
                    desk.client.tell("shell:openInFileManager", json!(shown));
                },
            )
            .symbol("folder")
            .into(),
            item(self.say("复制路径", "Copy Path"), move |desk| {
                desk.copy_path(&copied);
            })
            .symbol("doc.on.doc")
            .into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_whose_a_skill_is() {
        let own = SkillsState {
            sources: vec![
                json!({ "path": "/h/.claude/skills", "owner": "claude" }),
                json!({ "path": "/h/.agents/skills", "owner": null }),
                json!({ "path": "/h/.codex/skills", "owner": "codex" }),
            ],
            all: vec![
                json!({ "rootPaths": ["/h/.claude/skills", "/h/.agents/skills"] }),
                json!({ "rootPath": "/h/.codex/skills" }),
            ],
            ..SkillsState::default()
        };
        let owners = own.owners();
        assert_eq!(owners_of(&own.all[0], &owners), [SHARED, "claude"]);
        assert_eq!(owners_of(&own.all[1], &owners), ["codex"]);
        assert_eq!(own.count_in("/h/.agents/skills"), 1);
    }
}
