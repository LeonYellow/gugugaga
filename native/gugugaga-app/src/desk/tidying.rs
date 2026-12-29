//! Going through all workspaces to delete those nobody needs any more. Every one is looked at by git
//! first, once more right before it goes, and nothing is chosen from the beginning.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};

use super::parts::*;
use super::settings::size;
use super::sidebar::since;
use super::Desk;
use crate::backend::{new_id, now};

const DAY: u64 = 24 * 60 * 60_000;
const IDLE: u64 = 30 * DAY;
/// What was found this long ago is as good as new.
const FRESH: u64 = 2 * 60_000;
const ROW: f64 = 46.0;
const WIDE: f64 = 720.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Preset {
    #[default]
    All,
    Merged,
    Idle,
    Clean,
    Changed,
}

const PRESETS: [(Preset, (&str, &str)); 5] = [
    (Preset::All, ("全部", "All")),
    (Preset::Merged, ("已合并", "Merged")),
    (Preset::Idle, ("闲置 30 天以上", "Idle 30 Days")),
    (Preset::Clean, ("没有改动", "No Changes")),
    (Preset::Changed, ("有改动", "With Changes")),
];

/// A workspace that could go, and what git says of it.
#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    id: String,
    project: String,
    owner: String,
    name: String,
    branch: String,
    path: String,
    active_at: u64,
    /// Whether everything in it is committed. None when git could not tell.
    clean: Option<bool>,
    merged: bool,
    unpushed: bool,
    changes: u64,
    ahead: u64,
    /// Files only it has, although git ignores them.
    alone: Vec<String>,
    alone_count: u64,
    /// Repositories within it that have commits which are on no server, and whether there are any
    /// repositories at all.
    inner: Vec<String>,
    has_inner: bool,
    /// Other workspaces in its folder.
    nested: usize,
    /// It is on a disk that is not connected, or its folder is gone.
    is_away: bool,
    is_missing: bool,
    /// Becomes another one with everything that is written or committed in it.
    state: String,
    blockers: Vec<String>,
}

impl Candidate {
    /// None for what cannot be deleted at all.
    fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
        let list = |all: &Value| -> Vec<String> {
            let all = all.as_array().into_iter().flatten();
            all.filter_map(|it| it.as_str().map(ToOwned::to_owned))
                .collect()
        };
        let blockers = list(&value["blockers"]);
        let has = |name: &str| blockers.iter().any(|it| it == name);
        if has("main-worktree") || has("folder-repo") {
            return None;
        }
        let git = &value["git"];
        let landed = git["merge"]["headInDefaultBranch"] == true;
        let ahead = git["upstreamAhead"].as_u64().unwrap_or(0);
        let is_unknown = has("git-status-error") || has("unknown-base");
        Some(Self {
            id: text("worktreeId"),
            project: text("repoId"),
            owner: text("repoName"),
            name: text("displayName"),
            branch: text("branch").trim_start_matches("refs/heads/").to_owned(),
            path: text("path"),
            active_at: value["lastActivityAt"].as_u64().unwrap_or(0),
            clean: git["clean"].as_bool().filter(|_| !is_unknown),
            merged: list(&value["reasons"]).iter().any(|it| it == "merged"),
            unpushed: !landed && (ahead > 0 || has("unpushed-commits")),
            changes: git["dirtyFileCount"].as_u64().unwrap_or(0),
            ahead,
            alone: list(&git["atRiskLocalFiles"]["samplePaths"]),
            alone_count: git["atRiskLocalFiles"]["count"].as_u64().unwrap_or(0),
            inner: list(&git["atRiskLocalFiles"]["submodulesAtRisk"]),
            has_inner: !list(&git["atRiskLocalFiles"]["submodules"]).is_empty(),
            nested: list(&git["nested"]).len(),
            is_away: git["isAway"] == true,
            is_missing: git["missingCheckout"] == true,
            state: git["atRiskLocalFiles"]["state"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            blockers,
        })
    }

    fn has(&self, blocker: &str) -> bool {
        self.blockers.iter().any(|it| it == blocker)
    }

    /// It cannot be deleted now, whatever the user says.
    fn is_locked(&self) -> bool {
        self.has("locked-by-git") || self.is_away
    }

    /// Whether anything in it is nowhere else.
    fn loses(&self) -> bool {
        self.clean != Some(true)
            || self.unpushed
            || !self.inner.is_empty()
            || self.has("ignored-files")
            || self.has("dirty-editor-buffer")
    }

    fn fits(&self, preset: Preset, now: u64) -> bool {
        match preset {
            Preset::All => true,
            _ if self.is_locked() => false,
            Preset::Merged => self.merged,
            Preset::Idle => self.active_at > 0 && now.saturating_sub(self.active_at) >= IDLE,
            Preset::Clean => !self.loses(),
            // What git cannot tell is neither.
            Preset::Changed => self.loses() && self.clean.is_some(),
        }
    }

    /// Git refuses to delete these without being told twice. The user has seen what is lost. Commits
    /// are no reason for it, as the branch stays.
    fn needs_force(&self) -> bool {
        self.clean != Some(true) || self.has_inner
    }

    /// Whether something in it would be lost that is not what the user said yes to.
    fn has_changed_since(&self, before: &Self) -> bool {
        let is_new = |name: &str| self.has(name) && !before.has(name);
        (self.loses() && self.state != before.state)
            || (self.clean.is_none() && before.clean.is_some())
            || is_new("dirty-editor-buffer")
            || is_new("live-agent")
    }

    fn is_called(&self, wanted: &str) -> bool {
        let text = format!("{} {} {}", self.name, self.owner, self.branch).to_lowercase();
        wanted.split_whitespace().all(|word| text.contains(word))
    }
}

/// How far the deletion of one has come.
#[derive(Clone, Debug, PartialEq)]
enum Fate {
    Waiting,
    Going,
    Gone,
    Failed(String),
}

#[derive(Default)]
struct Run {
    all: Vec<Candidate>,
    next: VecDeque<Candidate>,
    fates: HashMap<String, Fate>,
    /// Branches that git kept, each with its workspace.
    kept: Vec<(String, String)>,
    /// How many wanted to run a script first that the user has not read.
    unread: usize,
}

impl Run {
    /// What lies in another one goes before that.
    fn new(mut all: Vec<Candidate>) -> Self {
        all.sort_by_key(|it| std::cmp::Reverse(it.path.len()));
        Self {
            next: all.iter().cloned().collect(),
            fates: all
                .iter()
                .map(|it| (it.id.clone(), Fate::Waiting))
                .collect(),
            kept: Vec::new(),
            unread: 0,
            all,
        }
    }

    fn count(&self, fits: impl Fn(&Fate) -> bool) -> usize {
        self.fates.values().filter(|it| fits(it)).count()
    }

    fn is_over(&self) -> bool {
        self.count(|it| matches!(it, Fate::Waiting | Fate::Going)) == 0
    }

    /// One that stayed within this one, which then has to stay as well.
    fn holds_failed(&self, own: &Candidate) -> bool {
        let within = format!("{}/", own.path.trim_end_matches('/'));
        self.all.iter().any(|it| {
            it.path.starts_with(&within) && matches!(self.fates.get(&it.id), Some(Fate::Failed(_)))
        })
    }
}

#[derive(Default)]
pub struct Tidying {
    is_open: bool,
    /// The user is asked whether to delete what they picked.
    asks: bool,
    rows: Vec<Candidate>,
    scanned_at: u64,
    /// The look at git that is under way, with how far it has come.
    scan: Option<String>,
    progress: (u64, u64),
    trouble: Vec<String>,
    sizes: HashMap<String, u64>,
    preset: Preset,
    query: String,
    newest_first: bool,
    picked: HashSet<String>,
    run: Option<Run>,
}

impl Tidying {
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Goes back from the question to the list. False when it was not asked.
    pub fn step_back(&mut self) -> bool {
        std::mem::take(&mut self.asks)
    }

    pub fn close(&mut self) {
        (self.is_open, self.asks) = (false, false);
    }

    fn shown(&self, now: u64) -> Vec<&Candidate> {
        let wanted = self.query.trim().to_lowercase();
        let mut all: Vec<&Candidate> = self.rows.iter().collect();
        all.retain(|it| it.is_called(&wanted) && it.fits(self.preset, now));
        // Those nobody knows anything of come last, whichever way it goes.
        all.sort_by_key(|it| {
            let at = if self.newest_first {
                u64::MAX - it.active_at
            } else {
                it.active_at
            };
            (it.active_at == 0, at)
        });
        all
    }

    fn picked(&self) -> Vec<Candidate> {
        let all = self.rows.iter().filter(|it| self.picked.contains(&it.id));
        all.cloned().collect()
    }

    /// Forgets what is gone, and what cannot be deleted any more.
    fn settle(&mut self) {
        let rows = &self.rows;
        self.picked
            .retain(|id| rows.iter().any(|it| it.id == *id && !it.is_locked()));
    }
}

impl Desk {
    pub(super) fn open_tidying(&mut self) {
        self.uncover();
        let own = &mut self.tidying;
        own.is_open = true;
        if own.run.as_ref().is_some_and(Run::is_over) {
            own.run = None;
        }
        if own.run.is_some() {
            return;
        }
        (own.preset, own.query, own.newest_first) = (Preset::All, String::new(), false);
        own.picked.clear();
        if own.scan.is_none() && now().saturating_sub(own.scanned_at) > FRESH {
            self.scan_spaces();
        }
        let cached = "workspaceSpace:getCachedAnalysis";
        self.client.ask(cached, vec![], |desk, told| {
            let told = told.unwrap_or_default();
            let all = told["worktrees"].as_array().into_iter().flatten();
            let sizes = all.filter_map(|it| {
                Some((
                    it["worktreeId"].as_str()?.to_owned(),
                    it["sizeBytes"].as_u64()?,
                ))
            });
            desk.tidying.sizes = sizes.collect();
        });
    }

    fn scan_spaces(&mut self) {
        self.report_unsaved();
        let id = new_id();
        let own = &mut self.tidying;
        (own.scan, own.progress) = (Some(id.clone()), (0, 0));
        own.trouble.clear();
        let request = json!({ "includeAllWorkspaces": true, "scanId": id });
        let scan = "workspaceCleanup:scan";
        self.client.ask(scan, vec![request], move |desk, told| {
            if desk.tidying.scan.as_ref() != Some(&id) {
                return;
            }
            desk.tidying.scan = None;
            match told {
                Ok(told) => {
                    desk.tidying.scanned_at = now();
                    desk.take_candidates(&told);
                    desk.note_trouble(&told);
                    desk.tidying.settle();
                }
                Err(error) => desk.tidying.trouble.push(error),
            }
        });
    }

    fn take_candidates(&mut self, told: &Value) {
        let all = told["candidates"].as_array().into_iter().flatten();
        self.tidying.rows = all.filter_map(Candidate::read).collect();
    }

    fn note_trouble(&mut self, told: &Value) {
        let mut trouble = Vec::new();
        for it in told["errors"].as_array().into_iter().flatten() {
            let text = |name: &str| it[name].as_str().unwrap_or_default().to_owned();
            trouble.push(if self.chinese {
                format!("{} 没能检查：{}", text("repoName"), text("message"))
            } else {
                format!(
                    "{} could not be checked: {}",
                    text("repoName"),
                    text("message")
                )
            });
        }
        let far = told["leftOut"].as_array().into_iter().flatten();
        let far: Vec<&str> = far.filter_map(Value::as_str).collect();
        if !far.is_empty() {
            let names = far.join(self.say("、", ", "));
            trouble.push(if self.chinese {
                format!("远程主机上的项目不在这里检查：{names}")
            } else {
                format!("Projects on remote hosts are not checked here: {names}")
            });
        }
        self.tidying.trouble = trouble;
    }

    /// The look at git has come a workspace further.
    pub(super) fn hear_scan(&mut self, news: &Value) {
        if self.tidying.scan.is_none() || self.tidying.scan.as_deref() != news["scanId"].as_str() {
            self.unchanged = true;
            return;
        }
        let count = |name: &str| news[name].as_u64().unwrap_or(0);
        self.tidying.progress = (count("scannedWorktreeCount"), count("totalWorktreeCount"));
        self.take_candidates(news);
        self.unchanged = !self.tidying.is_open;
    }

    // ---- deleting them ----

    fn begin_run(&mut self) {
        let picked = self.tidying.picked();
        if picked.is_empty() {
            return;
        }
        self.leaving.extend(picked.iter().map(|it| it.id.clone()));
        self.tidying.asks = false;
        self.tidying.run = Some(Run::new(picked));
        self.report_unsaved();
        self.remove_next_picked();
    }

    fn remove_next_picked(&mut self) {
        let Some(run) = self.tidying.run.as_mut() else {
            return;
        };
        let Some(own) = run.next.pop_front() else {
            return self.run_is_over();
        };
        if run.holds_failed(&own) {
            let why = self.say("里面的工作区没有删掉", "A workspace inside it stayed");
            return self.settle_fate(&own, Fate::Failed(why.into()));
        }
        run.fates.insert(own.id.clone(), Fate::Going);
        // Whatever happened since the user said yes counts.
        let request = json!({ "worktreeIds": [own.id] });
        let scan = "workspaceCleanup:scan";
        self.client.ask(scan, vec![request], move |desk, told| {
            let told = told.unwrap_or_default();
            let fresh = told["candidates"].as_array().and_then(|it| it.first());
            let fresh = fresh.and_then(Candidate::read);
            // The list says from now on what is there now.
            desk.tidying.rows.retain(|it| it.id != own.id);
            desk.tidying.rows.extend(fresh.clone());
            let why = match fresh {
                None => Some(("工作区已经不在了", "It is gone already")),
                Some(it) if it.is_locked() => Some(("被 Git 锁住了", "Git has it locked")),
                Some(it) if it.is_away => {
                    Some(("它所在的磁盘没有接上", "Its disk is not connected"))
                }
                Some(it) if it.nested > 0 => Some((
                    "里面还有别的工作区，先删掉它们",
                    "There are other workspaces inside. Delete those first",
                )),
                Some(it) if it.has_changed_since(&own) => Some((
                    "刚才又有了改动，重新检查以后再删",
                    "Something was changed in it just now. Look at it again first",
                )),
                Some(_) => None,
            };
            if let Some(why) = why {
                let why = desk.say(why.0, why.1).to_owned();
                return desk.settle_fate(&own, Fate::Failed(why));
            }
            desk.remove_candidate(own);
        });
    }

    fn remove_candidate(&mut self, own: Candidate) {
        let request = json!({ "worktreeId": own.id, "force": own.needs_force() });
        let remove = "worktrees:remove";
        self.client.ask(remove, vec![request], move |desk, done| {
            let done = match done {
                Ok(done) => done,
                Err(error) => {
                    let why = error.lines().next().unwrap_or_default().to_owned();
                    return desk.settle_fate(&own, Fate::Failed(why));
                }
            };
            let kept = done["nestedPreservedBranches"].as_array();
            let kept = kept.into_iter().flatten().chain([&done["preservedBranch"]]);
            let kept = kept.filter_map(|it| it["branchName"].as_str());
            let kept = kept.map(|it| (own.id.clone(), it.to_owned()));
            if let Some(run) = desk.tidying.run.as_mut() {
                run.kept.extend(kept);
                run.unread += usize::from(done["archiveHookSkipped"]["reason"] == "unread");
            }
            if desk.workspace.as_ref() == Some(&own.id) {
                desk.workspace = None;
            }
            desk.tidying.rows.retain(|it| it.id != own.id);
            desk.tidying.picked.remove(&own.id);
            desk.client.tell(
                "workspaceCleanup:recordRemovalSnapshotPrune",
                json!({ "worktreeId": own.id }),
            );
            desk.load_spaces(&own.project);
            desk.settle_fate(&own, Fate::Gone);
        });
    }

    fn settle_fate(&mut self, own: &Candidate, fate: Fate) {
        self.leaving.remove(&own.id);
        if let Some(run) = self.tidying.run.as_mut() {
            run.fates.insert(own.id.clone(), fate);
        }
        self.remove_next_picked();
    }

    fn run_is_over(&mut self) {
        let Some(run) = self.tidying.run.as_mut() else {
            return;
        };
        let kept = std::mem::take(&mut run.kept);
        let failed: Vec<String> = run
            .all
            .iter()
            .filter_map(|it| match run.fates.get(&it.id) {
                Some(Fate::Failed(why)) => Some(format!("{}: {why}", it.name)),
                _ => None,
            })
            .collect();
        let gone = run.count(|it| *it == Fate::Gone);
        let unread = std::mem::take(&mut run.unread);
        self.tell_kept_branches(&kept);
        self.tell_unread_scripts(unread);
        if self.tidying.is_open {
            return;
        }
        // Nobody sees how it went.
        self.tidying.run = None;
        let said = if self.chinese {
            format!("删除了 {gone} 个工作区")
        } else {
            format!("Deleted {gone} workspaces")
        };
        if failed.is_empty() {
            return self.tell(said, None);
        }
        let count = failed.len();
        let title = if self.chinese {
            format!("{said}，{count} 个没有删掉：")
        } else {
            format!("{said}, {count} stayed:")
        };
        let again = on(Self::open_tidying);
        let look = self.say("检查工作区…", "Review Workspaces…").to_owned();
        self.warn(
            format!("{title}\n{}", failed.join("\n")),
            Some((look, again)),
        );
    }

    // ---- what it looks like ----

    pub(super) fn tidying_layer(&self) -> Option<Element> {
        let own = &self.tidying;
        if !own.is_open {
            return None;
        }
        let parts = match &own.run {
            Some(run) => self.run_parts(run),
            None if own.asks => self.question_parts(),
            None => self.candidate_parts(),
        };
        let wide = WIDE.min(self.size.width - 60.0);
        let panel = column(parts).width(wide).gap(12.0).padding(18.0);
        Some(floating(&self.theme, "review workspaces", panel))
    }

    /// The most room a list takes.
    fn room_for_rows(&self, rows: usize) -> f64 {
        let most = (self.size.height - 330.0).clamp(ROW * 2.0, ROW * 10.0);
        (rows as f64 * ROW).min(most)
    }

    fn candidate_parts(&self) -> Vec<Element> {
        let (theme, own) = (&self.theme, &self.tidying);
        let quiet = theme.muted_foreground;
        let time = now();
        let shown = own.shown(time);
        let told = if own.scan.is_some() {
            let (done, all) = own.progress;
            let said = self.say("正在检查改动", "Looking at the changes");
            if all > 0 {
                format!("{said} {done}/{all}")
            } else {
                said.to_owned()
            }
        } else if own.scanned_at > 0 {
            let at = since(self.chinese, own.scanned_at, time);
            if self.chinese {
                format!("{at}检查的")
            } else {
                format!("Checked {at}")
            }
        } else {
            String::new()
        };
        let title = self.say("检查工作区", "Review Workspaces");
        let mut head = vec![
            words(title, 15.0, theme.foreground).semibold(),
            words(told, 12.0, quiet).grow(),
        ];
        head.push(if own.scan.is_some() {
            row([spinner(14.0)]).size(26.0, 26.0).justify(Align::Center)
        } else {
            let again = self.say("重新检查", "Check Again");
            symbol(theme, "arrow.clockwise", again, on(Self::scan_spaces))
        });
        let close = self.say("关闭", "Close");
        head.push(symbol(theme, "xmark", close, on(Self::uncover)));
        let mut parts = vec![row(head).gap(10.0)];
        for it in &own.trouble {
            parts.push(
                row([
                    icon("exclamationmark.triangle", 12.0, theme.warning),
                    words(it, 12.0, quiet).lines(3).grow(),
                ])
                .gap(7.0),
            );
        }
        parts.push(self.preset_chips(time));
        parts.push(self.candidate_search());
        parts.push(self.candidate_list(&shown, time));
        parts.push(self.candidate_foot(&shown));
        parts
    }

    fn preset_chips(&self, time: u64) -> Element {
        let (theme, own) = (&self.theme, &self.tidying);
        let wanted = own.query.trim().to_lowercase();
        let chips = PRESETS.iter().map(|(preset, said)| {
            let preset = *preset;
            let all = own.rows.iter();
            let count = all.filter(|it| it.is_called(&wanted) && it.fits(preset, time));
            let is_on = own.preset == preset;
            let color = if is_on {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let title = self.say(said.0, said.1);
            row([
                words(title, 12.5, color).medium(),
                words(count.count().to_string(), 11.5, theme.muted_foreground),
            ])
            .name(format!("only {title}"))
            .gap(5.0)
            .height(26.0)
            .pad_x(9.0)
            .radius(6.0)
            .background_if(is_on, theme.accent)
            .hover(theme.accent.alpha(0.6))
            .on_click(on(move |desk| desk.tidying.preset = preset))
        });
        row(chips.collect::<Vec<_>>()).gap(2.0).wrap()
    }

    fn candidate_search(&self) -> Element {
        let (theme, own) = (&self.theme, &self.tidying);
        let hint = self.say("按名称、项目或分支找", "Find by name, project or branch");
        let mut text = typed(theme, &own.query, hint);
        text.focused = true;
        text.changed = Some(hears(|desk: &mut Self, text| desk.tidying.query = text));
        let ways = [
            (false, ("最久没用的在前", "Oldest First")),
            (true, ("最近用过的在前", "Newest First")),
        ];
        let chosen = ways[usize::from(own.newest_first)].1;
        let newest_first = own.newest_first;
        let items = menu(move |desk| {
            let one = |(way, said): (bool, (&'static str, &'static str))| -> Item {
                let act = item(desk.say(said.0, said.1), move |desk| {
                    desk.tidying.newest_first = way;
                });
                act.checked(way == newest_first).into()
            };
            ways.map(one).into()
        });
        let shown = words(self.say(chosen.0, chosen.1), 12.5, theme.foreground);
        let sort = self.say("排序", "Order");
        row([
            boxed(theme, field(text).name("find workspaces to delete")).grow(),
            chooser(theme, sort, vec![shown], items),
        ])
        .gap(8.0)
    }

    fn candidate_list(&self, shown: &[&Candidate], time: u64) -> Element {
        let (theme, own) = (&self.theme, &self.tidying);
        if shown.is_empty() {
            let said = if own.scan.is_some() && own.rows.is_empty() {
                self.say(
                    "正在看每个工作区里有什么。可以先关掉，等会儿再来",
                    "Looking into every workspace. You can close this and come back",
                )
            } else if own.rows.is_empty() {
                self.say("没有可以删除的工作区", "There are no workspaces to delete")
            } else {
                self.say("没有符合的工作区", "No workspace fits")
            };
            return row([words(said, 13.0, theme.muted_foreground)])
                .height(ROW * 2.0)
                .justify(Align::Center);
        }
        let rows: Vec<Element> = shown
            .iter()
            .map(|it| self.candidate_row(it, time))
            .collect();
        let keys: Vec<String> = shown.iter().map(|it| it.id.clone()).collect();
        let all = list(List::new(
            rows.len(),
            RowHeight::Exactly(ROW),
            move |at| keys[at].clone(),
            move |at| rows[at].clone(),
        ));
        column([all.name("candidates")])
            .height(self.room_for_rows(shown.len()))
            .radius(9.0)
            .clip()
            .border(theme.border)
    }

    /// What stands beside a workspace: what would be lost, or why nothing is.
    fn verdict(&self, it: &Candidate) -> (String, Rgba) {
        let theme = &self.theme;
        let loses = self.what_is_lost(it);
        if it.is_away {
            let said = self.say("所在的磁盘没有接上", "Its disk is not connected");
            return (said.into(), theme.muted_foreground);
        }
        if it.is_locked() {
            let said = self.say(
                "被 Git 锁住了，先运行 git worktree unlock",
                "Git has it locked. Run git worktree unlock first",
            );
            return (said.into(), theme.muted_foreground);
        }
        if it.nested > 0 {
            let inside = if self.chinese {
                format!("里面还有 {} 个工作区，要先删它们", it.nested)
            } else {
                format!(
                    "Has {} workspaces inside, which have to go first",
                    it.nested
                )
            };
            let all = [inside, loses].into_iter().filter(|it| !it.is_empty());
            return (all.collect::<Vec<_>>().join(" · "), theme.warning);
        }
        if !loses.is_empty() {
            return (loses, theme.warning);
        }
        if it.is_missing {
            let said = self.say(
                "文件夹已经不在了，只清掉记录",
                "Its folder is gone. Only the record goes",
            );
            return (said.into(), theme.muted_foreground);
        }
        if it.merged {
            let said = self.say("已经合并", "Merged");
            return (said.into(), theme.success);
        }
        let said = self.say("没有改动", "No changes");
        (said.into(), theme.muted_foreground)
    }

    /// Everything in it that is nowhere else, in one line.
    fn what_is_lost(&self, it: &Candidate) -> String {
        let mut told: Vec<String> = Vec::new();
        let count = |count: u64, zh: &str, en: &str| {
            if self.chinese {
                format!("{count} {zh}")
            } else {
                format!("{count} {en}")
            }
        };
        if it.clean.is_none() {
            told.push(
                self.say("看不出有没有改动", "Git cannot tell what changed")
                    .into(),
            );
        } else if it.changes > 0 {
            told.push(count(it.changes, "个文件没提交", "files not committed"));
        } else if it.clean == Some(false) {
            told.push(self.say("有没提交的改动", "Uncommitted changes").into());
        }
        if it.unpushed {
            told.push(if it.ahead > 0 {
                count(it.ahead, "个提交没推送", "commits not pushed")
            } else {
                self.say("有没推送的提交", "Commits not pushed").into()
            });
        }
        if it.has("dirty-editor-buffer") {
            told.push(self.say("有没保存的文件", "Unsaved files").into());
        }
        if let Some(one) = it.inner.first() {
            told.push(match (it.inner.len(), self.chinese) {
                (1, true) => format!("子模块 {one} 里有没推送的提交，找不回来"),
                (1, false) => format!("Commits in {one} that are nowhere else"),
                (all, true) => format!("{all} 个子模块里有没推送的提交，找不回来"),
                (all, false) => format!("Commits in {all} submodules that are nowhere else"),
            });
        }
        if it.has("ignored-files") {
            told.push(match (it.alone.first(), it.alone_count) {
                (Some(one), 1) if self.chinese => format!("只有这里有 {one}"),
                (Some(one), 1) => format!("{one} is only here"),
                (Some(one), all) if self.chinese => format!("只有这里有 {one} 等 {all} 个"),
                (Some(one), all) => format!("{one} and {} more only here", all - 1),
                (None, _) => self
                    .say("有只在这里的本地文件", "Local files only here")
                    .into(),
            });
        }
        told.join(" · ")
    }

    /// What goes on in it, or what the user did to keep it.
    fn keepsakes(&self, it: &Candidate) -> Vec<Element> {
        let quiet = self.theme.muted_foreground;
        let all = [
            ("pinned", "pin.fill", ("置顶了", "Pinned")),
            ("active-workspace", "eye", ("正开着", "Open")),
            (
                "live-agent",
                "sparkles",
                ("里面有 Agent 在干活", "An agent is at work"),
            ),
            (
                "running-terminal",
                "terminal",
                ("里面有命令在跑", "A command runs"),
            ),
        ];
        let there = all.into_iter().filter(|(name, ..)| it.has(name));
        let shown = there.map(|(_, sign, said)| {
            let said = self.say(said.0, said.1);
            row([icon(sign, 11.0, quiet)]).name(said).hint(said)
        });
        shown.collect()
    }

    fn candidate_row(&self, it: &Candidate, time: u64) -> Element {
        let (theme, own) = (&self.theme, &self.tidying);
        let quiet = theme.muted_foreground;
        let is_picked = own.picked.contains(&it.id);
        let check = if it.is_locked() {
            icon("lock", 13.0, quiet)
        } else if is_picked {
            icon("checkmark.circle.fill", 15.0, theme.primary)
        } else {
            icon("circle", 15.0, quiet)
        };
        let (verdict, color) = self.verdict(it);
        let mut name = vec![
            words(&it.name, 13.0, theme.foreground).medium().shrink(),
            words(&it.owner, 12.0, quiet).shrink(),
        ];
        name.extend(self.keepsakes(it));
        let age = if it.active_at > 0 {
            since(self.chinese, it.active_at, time)
        } else {
            self.say("不知道", "Unknown").into()
        };
        let mut parts = vec![
            row([check]).width(18.0).justify(Align::Center),
            column([row(name).gap(7.0), words(verdict, 12.0, color)])
                .gap(1.0)
                .grow(),
        ];
        if let Some(bytes) = own.sizes.get(&it.id) {
            parts.push(words(size(*bytes), 12.0, quiet));
        }
        parts.push(row([space(), words(age, 12.0, quiet)]).width(84.0));
        let line = row(parts)
            .name(format!(
                "{} {}",
                if is_picked { "picked" } else { "candidate" },
                it.name
            ))
            .hint(self.short_path(&it.path))
            .gap(10.0)
            .height(ROW)
            .pad_x(12.0)
            .background_if(is_picked, theme.accent.alpha(0.5));
        if it.is_locked() {
            return line;
        }
        let id = it.id.clone();
        line.hover(theme.accent.alpha(0.6))
            .on_click(on(move |desk| {
                let picked = &mut desk.tidying.picked;
                if !picked.remove(&id) {
                    picked.insert(id.clone());
                }
            }))
    }

    fn candidate_foot(&self, shown: &[&Candidate]) -> Element {
        let (theme, own) = (&self.theme, &self.tidying);
        let ids: Vec<String> = shown
            .iter()
            .filter(|it| !it.is_locked())
            .map(|it| it.id.clone())
            .collect();
        let has_all = !ids.is_empty() && ids.iter().all(|it| own.picked.contains(it));
        let title = if has_all {
            self.say("都不选", "Pick None")
        } else {
            self.say("全选", "Pick All")
        };
        let turn = on(move |desk: &mut Self| {
            for id in &ids {
                if has_all {
                    desk.tidying.picked.remove(id);
                } else {
                    desk.tidying.picked.insert(id.clone());
                }
            }
        });
        let count = own.picked.len();
        let bytes: u64 = own.picked.iter().filter_map(|it| own.sizes.get(it)).sum();
        let mut told = match (count, self.chinese) {
            (0, _) => String::new(),
            (_, true) => format!("选了 {count} 个"),
            (_, false) => format!("{count} picked"),
        };
        if bytes > 0 && count > 0 {
            told = format!("{told} · {}", size(bytes));
        }
        let delete = self.say("删除…", "Delete…");
        let ask = on(|desk: &mut Self| desk.tidying.asks = !desk.tidying.picked.is_empty());
        let faint = if count == 0 { 0.45 } else { 1.0 };
        row([
            button(theme, title, Kind::Quiet, turn),
            words(told, 12.5, theme.muted_foreground).grow(),
            button(theme, delete, Kind::Destructive, ask)
                .name("delete the picked")
                .opacity(faint),
        ])
        .gap(10.0)
    }

    /// Asks once more, with everything that would be lost.
    fn question_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let picked = self.tidying.picked();
        let count = picked.len();
        let title = if self.chinese {
            format!("删除 {count} 个工作区？")
        } else {
            format!("Delete {count} Workspaces?")
        };
        let mut parts = vec![words(title, 15.0, theme.foreground).semibold()];
        if picked.iter().any(|it| it.has("live-agent")) {
            let said = self.say(
                "有的里面 Agent 正在干活，删除会让它停下",
                "Agents are at work in some of them, and are stopped",
            );
            parts.push(
                row([
                    icon("exclamationmark.triangle.fill", 13.0, theme.warning),
                    words(said, 13.0, theme.foreground).lines(2).grow(),
                ])
                .gap(8.0),
            );
        }
        let (loses, others): (Vec<&Candidate>, Vec<&Candidate>) =
            picked.iter().partition(|it| it.loses());
        let of = |title: &'static str, all: Vec<&Candidate>| {
            let rows = all.into_iter().map(|it| {
                let lost = self.what_is_lost(it);
                self.settings_row(&format!("{}  ·  {}", it.name, it.owner), &lost, vec![])
            });
            self.settings_part(title, rows.collect())
        };
        let mut lists = Vec::new();
        if !loses.is_empty() {
            let title = self.say("这些里面的东西会丢失", "What Is in These Is Lost");
            lists.push(of(title, loses));
        }
        if !others.is_empty() {
            let title = self.say("这些里面没有只在本地的东西", "Nothing Is Lost with These");
            lists.push(of(title, others));
        }
        let most = (self.size.height - 300.0).clamp(120.0, 420.0);
        parts.push(scroll([column(lists).gap(12.0)]).up_to(most));
        let about = self.say(
            "文件夹会从磁盘上删除。没有合并的分支会留着。",
            "Their folders go from the disk. Branches that are not merged stay.",
        );
        parts.push(words(about, 12.5, theme.muted_foreground).lines(2));
        parts.push(
            row([
                space(),
                button(
                    theme,
                    self.say("返回", "Back"),
                    Kind::Quiet,
                    on(|desk: &mut Self| desk.tidying.asks = false),
                ),
                button(
                    theme,
                    self.say("永久删除", "Delete for Good"),
                    Kind::Destructive,
                    on(Self::begin_run),
                ),
            ])
            .gap(8.0),
        );
        parts
    }

    /// How far the deletion has come.
    fn run_parts(&self, run: &Run) -> Vec<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let (all, gone) = (run.all.len(), run.count(|it| *it == Fate::Gone));
        let failed = run.count(|it| matches!(it, Fate::Failed(_)));
        let is_over = run.is_over();
        let title = match (is_over, self.chinese) {
            (false, true) => format!("正在删除 {all} 个工作区"),
            (false, false) => format!("Deleting {all} Workspaces"),
            (true, true) => format!("删除了 {gone} 个工作区"),
            (true, false) => format!("Deleted {gone} Workspaces"),
        };
        let told = match (failed, self.chinese) {
            (0, _) => format!("{gone}/{all}"),
            (_, true) => format!("{gone}/{all}，{failed} 个没有删掉"),
            (_, false) => format!("{gone}/{all}, {failed} stayed"),
        };
        let mut lines: Vec<&Candidate> = run.all.iter().collect();
        // What went wrong is what they want to read.
        lines.sort_by_key(|it| !matches!(run.fates.get(&it.id), Some(Fate::Failed(_))));
        let rows = lines.into_iter().map(|it| {
            let fate = run.fates.get(&it.id).unwrap_or(&Fate::Waiting);
            let (sign, said) = match fate {
                Fate::Waiting => (
                    icon("clock", 13.0, quiet),
                    self.say("等着", "Waiting").into(),
                ),
                Fate::Going => (spinner(12.0), self.say("正在删除…", "Deleting…").into()),
                Fate::Gone => (
                    icon("checkmark", 13.0, theme.success),
                    self.say("删掉了", "Deleted").into(),
                ),
                Fate::Failed(why) => (
                    icon("exclamationmark.triangle", 13.0, theme.destructive),
                    why.clone(),
                ),
            };
            row([
                row([sign]).width(18.0).justify(Align::Center),
                words(&it.name, 13.0, theme.foreground),
                words(&it.owner, 12.0, quiet),
                space(),
                words(said, 12.0, quiet).shrink(),
            ])
            .name(format!("fate of {}", it.name))
            .gap(9.0)
            .height(34.0)
            .pad_x(12.0)
        });
        let rows: Vec<Element> = rows.collect();
        let most = (self.size.height - 260.0).clamp(100.0, 380.0);
        let done = if is_over {
            let done = on(|desk: &mut Self| desk.tidying.run = None);
            button(theme, self.say("完成", "Done"), Kind::Primary, done)
        } else {
            let title = self.say("在后台接着删", "Go On in the Background");
            button(theme, title, Kind::Secondary, on(Self::uncover))
        };
        vec![
            row([
                words(title, 15.0, theme.foreground).semibold().grow(),
                words(told, 12.5, quiet),
            ])
            .gap(10.0),
            scroll(rows).up_to(most),
            row([space(), done]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(change: Value) -> Candidate {
        let mut value = json!({
            "worktreeId": "p::/w/a", "repoId": "p", "repoName": "demo", "displayName": "a",
            "branch": "refs/heads/feat/a", "path": "/w/a", "lastActivityAt": 1000 * DAY,
            "reasons": [], "blockers": [],
            "git": { "clean": true, "upstreamAhead": null, "dirtyFileCount": 0,
                "atRiskLocalFiles": { "count": 0, "samplePaths": [] },
                "merge": { "headInDefaultBranch": false } },
        });
        for (name, new) in change.as_object().unwrap() {
            match (value[name].as_object_mut(), new.as_object()) {
                (Some(own), Some(new)) => own.extend(new.clone()),
                _ => value[name] = new.clone(),
            }
        }
        Candidate::read(&value).unwrap()
    }

    #[test]
    fn sorts_workspaces_by_what_would_be_lost() {
        let time = 1031 * DAY;
        let fits = |it: &Candidate| -> Vec<Preset> {
            let all = PRESETS.iter().map(|it| it.0);
            all.filter(|preset| it.fits(*preset, time)).collect()
        };
        use Preset::*;
        assert_eq!(fits(&candidate(json!({}))), [All, Idle, Clean]);
        let merged = json!({ "reasons": ["merged"], "lastActivityAt": time,
            "git": { "merge": { "headInDefaultBranch": true }, "upstreamAhead": 2 } });
        assert_eq!(fits(&candidate(merged)), [All, Merged, Clean]);
        let dirty = json!({ "blockers": ["dirty-files"], "lastActivityAt": 0,
            "git": { "clean": false, "dirtyFileCount": 3 } });
        assert_eq!(fits(&candidate(dirty)), [All, Changed]);
        let alone = json!({ "blockers": ["ignored-files"], "lastActivityAt": time });
        assert_eq!(fits(&candidate(alone)), [All, Changed]);
        // Git could not tell, so nobody says that nothing changed.
        let unknown = json!({ "blockers": ["git-status-error"], "lastActivityAt": time,
            "git": { "clean": null } });
        assert_eq!(fits(&candidate(unknown)), [All]);
        let locked = json!({ "blockers": ["locked-by-git"] });
        assert_eq!(fits(&candidate(locked)), [All]);
        let main = json!({ "worktreeId": "m", "blockers": ["main-worktree"] });
        assert_eq!(Candidate::read(&main), None);
    }

    #[test]
    fn knows_what_cannot_go_or_needs_more_than_a_yes() {
        let away =
            json!({ "blockers": ["git-status-error"], "git": { "clean": null, "isAway": true } });
        assert!(candidate(away).is_locked());
        // The branch of these stays, so nothing has to be forced.
        let ahead = json!({ "blockers": ["unpushed-commits"], "git": { "upstreamAhead": 2 } });
        let ahead = candidate(ahead);
        assert!(ahead.loses() && !ahead.needs_force());
        let inner = json!({ "git": { "atRiskLocalFiles": { "submodules": ["lib"] } } });
        let inner = candidate(inner);
        assert!(!inner.loses() && inner.needs_force());
        let risky = json!({ "submodules": ["lib"], "submodulesAtRisk": ["lib"] });
        assert!(candidate(json!({ "git": { "atRiskLocalFiles": risky } })).loses());
    }

    #[test]
    fn notices_what_came_after_the_user_said_yes() {
        let before = candidate(json!({}));
        assert!(!before.has_changed_since(&before) && !before.needs_force());
        let with = |state: &str| json!({ "count": 0, "samplePaths": [], "state": state });
        for later in [
            json!({ "blockers": ["dirty-files"],
                "git": { "clean": false, "dirtyFileCount": 1, "atRiskLocalFiles": with("b") } }),
            json!({ "blockers": ["unpushed-commits"], "git": { "atRiskLocalFiles": with("b") } }),
            json!({ "blockers": ["live-agent"] }),
            json!({ "blockers": ["ignored-files"],
                "git": { "atRiskLocalFiles": { "count": 1, "samplePaths": [".env"], "state": "b" } } }),
            json!({ "blockers": ["git-status-error"], "git": { "clean": null } }),
        ] {
            assert!(
                candidate(later.clone()).has_changed_since(&before),
                "{later}"
            );
        }
        let dirty = |state: &str| {
            candidate(json!({ "blockers": ["dirty-files"],
                "git": { "clean": false, "dirtyFileCount": 1, "atRiskLocalFiles": with(state) } }))
        };
        assert!(dirty("b").needs_force() && !dirty("b").has_changed_since(&dirty("b")));
        // As many files as before, but others.
        assert!(dirty("c").has_changed_since(&dirty("b")));
        // Nothing left to lose is nothing to ask about.
        assert!(!before.has_changed_since(&dirty("b")));
    }

    #[test]
    fn deletes_what_lies_within_first() {
        let at = |path: &str| candidate(json!({ "worktreeId": path, "path": path }));
        let mut run = Run::new(vec![at("/w/a"), at("/w/a/inner"), at("/w/ab")]);
        let order: Vec<&str> = run.next.iter().map(|it| it.path.as_str()).collect();
        assert_eq!(order, ["/w/a/inner", "/w/ab", "/w/a"]);
        assert!(!run.holds_failed(&at("/w/a")));
        run.fates
            .insert("/w/a/inner".into(), Fate::Failed("x".into()));
        assert!(run.holds_failed(&at("/w/a")) && !run.holds_failed(&at("/w/ab")));
        assert!(!run.is_over());
    }
}
