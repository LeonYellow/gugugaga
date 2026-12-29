//! What projects are recognized by: a drawing, a picture or an emoji the user chose, or else letters of
//! their name. No two that look alike have the same colour, as long as there are enough of them. The web
//! interface and phones come to the same answers.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::grammar::is_word;
use gugugaga_kit::theme::{Rgb, Rgba, Theme};
use gugugaga_kit::thumb::Thumb;
use objc2_foundation::NSString;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use unicode_segmentation::UnicodeSegmentation;

use super::model::Project;
use super::Desk;

/// Those nobody chose a colour for get these, one after the other.
const COLORS: [u32; 7] = [
    0x8b5cf6, 0xec4899, 0xef4444, 0xf97316, 0xeab308, 0x22c55e, 0x14b8a6,
];
const GRAY: Rgba = Rgba::hex(0x737373);
/// As large as a picture is ever shown.
const LARGEST: f64 = 44.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Sign {
    /// One or two.
    Letters(String),
    /// A drawing by the name the web interface has for it.
    Drawn(String),
    Emoji(String),
    /// The address of a picture, which may hold all of it.
    Picture(Arc<str>),
}

impl Sign {
    pub fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().filter(|it| !it.is_empty());
        Some(match value["type"].as_str()? {
            "letters" => Self::Letters(text("text")?.to_owned()),
            "lucide" => Self::Drawn(text("name")?.to_owned()),
            "emoji" => Self::Emoji(text("emoji")?.to_owned()),
            "image" => Self::Picture(text("src")?.into()),
            _ => return None,
        })
    }

    /// Those with the same are told apart by their colours. Pictures and emoji have their own.
    fn family(&self) -> Option<&str> {
        match self {
            Self::Letters(_) => Some(""),
            Self::Drawn(name) => Some(name),
            Self::Emoji(_) | Self::Picture(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub sign: Sign,
    pub color: Rgba,
}

#[derive(Default)]
pub struct Marks {
    all: HashMap<String, Mark>,
    /// Pictures by their addresses, as far as they are there.
    pictures: HashMap<Arc<str>, Option<Rc<Thumb>>>,
}

// ---- letters ----

/// Words that say nothing about which project it is.
const FILLERS: [&str; 18] = [
    "the", "a", "an", "of", "and", "js", "ts", "jsx", "tsx", "py", "rb", "rs", "io", "com", "org",
    "net", "dev", "git",
];

fn whole(name: &str) -> String {
    // The system keeps names with accents apart from their letters.
    let name = NSString::from_str(name);
    name.precomposedStringWithCanonicalMapping().to_string()
}

/// `myApp2` is made of `my`, `App` and `2`.
fn words_of(name: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let mut before: Option<char> = None;
    for letter in whole(name).chars() {
        let is_part = is_word(letter) && letter != '_' || matches!(letter, '\u{200c}' | '\u{200d}');
        if !is_part {
            before = None;
            continue;
        }
        let is_mark = !letter.is_alphanumeric();
        let begins = before.is_none_or(|it| {
            let turns_large = letter.is_uppercase() && (it.is_lowercase() || it.is_numeric());
            !is_mark && (turns_large || it.is_numeric() != letter.is_numeric())
        });
        match all.last_mut().filter(|_| !begins) {
            Some(word) => word.push(letter),
            None => all.push(letter.into()),
        }
        if !is_mark {
            before = Some(letter);
        }
    }
    let meant = |it: &&String| !FILLERS.contains(&it.to_lowercase().as_str());
    let meaningful: Vec<String> = all.iter().filter(meant).cloned().collect();
    if meaningful.is_empty() {
        all
    } else {
        meaningful
    }
}

fn is_full_width(letter: &str) -> bool {
    letter.starts_with(|it| ('\u{ff01}'..='\u{ff60}').contains(&it))
}

fn is_latin(letter: char) -> bool {
    letter.is_ascii_alphabetic()
        || matches!(letter, 'ª' | 'º' | 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='\u{2af}')
        || matches!(letter, '\u{1e00}'..='\u{1eff}' | '\u{2c60}'..='\u{2c7f}' | '\u{a720}'..='\u{a7ff}')
}

/// Letters that say enough by themselves, as those of most scripts do.
fn stands_alone(letter: &str) -> bool {
    let first = letter.chars().next().unwrap_or(' ');
    is_full_width(letter) || (first.is_alphabetic() && !is_latin(first))
}

/// Letters and digits only, and two of them at most.
pub fn clean(text: &str) -> Option<String> {
    let text = whole(text.trim());
    let letters = text.graphemes(true).filter(|it| {
        let mut parts = it.chars();
        let first = parts.next().is_some_and(char::is_alphanumeric);
        first
            && it.len() <= 32
            && parts.all(|it| is_word(it) || matches!(it, '\u{200c}' | '\u{200d}'))
    });
    let found: String = letters.take(2).collect();
    (!found.is_empty()).then_some(found)
}

/// The letters somebody would choose, unless others have them already.
pub fn letters_of(name: &str, taken: &HashSet<String>) -> String {
    let words = words_of(name).into_iter().map(|word| {
        let large = word.to_uppercase();
        let letters = large.graphemes(true).map(ToOwned::to_owned);
        let is_letter = |it: &String| it.starts_with(char::is_alphanumeric);
        letters.filter(is_letter).collect::<Vec<String>>()
    });
    let words: Vec<Vec<String>> = words.filter(|it| !it.is_empty()).collect();
    let Some((first, rest)) = words.split_first() else {
        return "?".into();
    };
    let lead = &first[0];
    if stands_alone(lead) {
        return clean(lead).unwrap_or_else(|| "?".into());
    }
    let later = &first[1..];
    // Consonants say more about how a word looks than vowels do.
    let is_consonant =
        |it: &&String| it.starts_with(|it: char| it.is_alphabetic() && !"AEIOUY".contains(it));
    let pair = |other: &String| format!("{lead}{other}");
    let mut all: Vec<String> = rest.iter().map(|it| pair(&it[0])).collect();
    all.push(later.first().map_or_else(|| lead.clone(), pair));
    all.extend(later.iter().filter(is_consonant).map(pair));
    all.extend(later.iter().map(pair));
    all.extend(rest.iter().map(|it| it.iter().take(2).cloned().collect()));
    all.push(lead.clone());
    let fits = |it: &String| {
        let mut parts = it.graphemes(true);
        parts.clone().count() == 1 || !parts.any(stands_alone)
    };
    let all: Vec<String> = all
        .iter()
        .filter(|it| fits(it))
        .filter_map(|it| clean(it))
        .collect();
    let free = all.iter().find(|it| !taken.contains(*it));
    free.or(all.first()).cloned().unwrap_or_else(|| "?".into())
}

/// How large letters are drawn, as a share of the mark, so that `WW` fits and `TI` is not lost in it.
fn share(letters: &str) -> f64 {
    let wide = |it: &str| match it {
        "I" => 0.3,
        "J" => 0.52,
        "L" | "F" | "E" => 0.58,
        "T" | "Z" | "S" | "P" | "Y" => 0.63,
        "B" | "R" | "X" | "K" | "V" | "A" => 0.67,
        "C" | "D" | "U" | "G" | "H" | "N" => 0.73,
        "O" | "Q" => 0.76,
        "M" => 0.86,
        "W" => 0.96,
        _ if it.len() == 1 && it.starts_with(|it: char| it.is_ascii_digit()) => 0.62,
        _ => 1.0,
    };
    let count = letters.graphemes(true).count();
    let width: f64 = letters.to_uppercase().graphemes(true).map(wide).sum();
    let high = if count > 1 { 0.8 } else { 0.72 };
    f64::min(high, 0.8 / width.max(0.01))
}

// ---- which one each has ----

/// Those that were there first keep what they have when another one comes.
pub fn resolve(projects: &[Project]) -> HashMap<String, Mark> {
    let mut ordered: Vec<&Project> = projects.iter().collect();
    ordered.sort_by(|a, b| (a.added, &a.id).cmp(&(b.added, &b.id)));
    let chosen = |it: &&Project| match &it.sign {
        Some(Sign::Letters(text)) => Some(text.to_uppercase()),
        _ => None,
    };
    let mut taken: HashSet<String> = ordered.iter().filter_map(chosen).collect();
    let signs: Vec<Sign> = ordered
        .iter()
        .map(|project| {
            let own = project.sign.clone();
            let own = own.or_else(|| (project.name == "~").then(|| Sign::Drawn("House".into())));
            own.unwrap_or_else(|| {
                let letters = letters_of(&project.name, &taken);
                taken.insert(letters.clone());
                Sign::Letters(letters)
            })
        })
        .collect();
    let mut used: HashMap<&str, usize> = HashMap::new();
    let mut all = HashMap::new();
    for (project, sign) in ordered.iter().zip(&signs) {
        let color = match (project.color, sign.family()) {
            (Some(color), _) => color,
            (None, None) => GRAY,
            (None, Some(family)) => {
                let same = ordered.iter().zip(&signs);
                let same = same.filter(|it| it.1.family() == Some(family));
                let theirs: Vec<Rgba> = same.filter_map(|it| it.0.color).collect();
                let free = COLORS
                    .map(Rgba::hex)
                    .into_iter()
                    .filter(|it| !theirs.contains(it));
                // The first home is a place like no other, and needs none.
                let home = (family == "House").then_some(GRAY);
                let free: Vec<Rgba> = home.into_iter().chain(free).collect();
                let next = used.entry(family).or_default();
                let color = free.get(*next % free.len().max(1)).copied();
                *next += 1;
                color.unwrap_or(GRAY)
            }
        };
        let sign = sign.clone();
        all.insert(project.id.clone(), Mark { sign, color });
    }
    all
}

// ---- what they look like ----

/// The drawings one can choose from, with their names. The last is for those that have it already.
pub const DRAWINGS: [(&str, (&str, &str)); 20] = [
    ("Folder", ("文件夹", "Folder")),
    ("Code2", ("代码", "Code")),
    ("SquareTerminal", ("终端", "Terminal")),
    ("Bot", ("Agent", "Agent")),
    ("Package", ("软件包", "Package")),
    ("Database", ("数据库", "Database")),
    ("Globe", ("网站", "Web")),
    ("Server", ("服务器", "Server")),
    ("Cpu", ("计算", "Compute")),
    ("Layers", ("层", "Layers")),
    ("Braces", ("接口", "API")),
    ("Rocket", ("发布", "Launch")),
    ("Wrench", ("工具", "Tools")),
    ("Briefcase", ("工作", "Work")),
    ("Building2", ("公司", "Company")),
    ("Palette", ("设计", "Design")),
    ("Gauge", ("指标", "Metrics")),
    ("Sparkles", ("AI", "AI")),
    ("Shapes", ("形状", "Shapes")),
    ("House", ("家", "Home")),
];

/// A drawing, ready to be tinted. From Lucide, whose license (ISC) allows it.
fn drawing(name: &str) -> Rc<Vec<u8>> {
    static SHAPES: OnceLock<HashMap<String, String>> = OnceLock::new();
    thread_local! {
        static MADE: std::cell::RefCell<HashMap<String, Rc<Vec<u8>>>> = std::cell::RefCell::default();
    }
    let shapes = SHAPES
        .get_or_init(|| serde_json::from_str(include_str!("art/marks.json")).unwrap_or_default());
    let name = if shapes.contains_key(name) {
        name
    } else {
        "Folder"
    };
    MADE.with_borrow_mut(|made| {
        let known = made.entry(name.to_owned()).or_insert_with(|| {
            let shapes = shapes.get(name).map_or("", String::as_str);
            let frame = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'>";
            Rc::new(format!("{frame}{shapes}</svg>").into_bytes())
        });
        Rc::clone(known)
    })
}

/// A faint ground of a colour, and a shade of the same that can be read on it.
fn soft(color: Rgb, dark: bool) -> (Rgba, Rgba) {
    let (end, below) = if dark {
        (Rgb::hex(0xffffff), Rgb::hex(0x353535))
    } else {
        (Rgb::hex(0x000000), Rgb::hex(0xeaeaea))
    };
    let shifted = |by: f64| end.mixed(color, by);
    // Of what is as dark or as light as the ground nothing would be seen.
    let ground = if color.contrast(below) < 1.6 {
        shifted(0.6)
    } else {
        color
    };
    let ground = Rgba {
        rgb: ground,
        alpha: 0.2,
    };
    let steps = (12..=20).map(|it| shifted(f64::from(it) / 20.0));
    let mut readable = steps.filter(|it| it.contrast(ground.over(below)) >= 6.0);
    let front = readable.next().unwrap_or(end);
    (
        ground,
        Rgba {
            rgb: front,
            alpha: 1.0,
        },
    )
}

/// Draws a mark in a square of this size.
pub fn drawn(theme: &Theme, mark: &Mark, picture: Option<&Rc<Thumb>>, size: f64) -> Element {
    let tile = |inner: Element| row([inner]).justify(Align::Center).size(size, size);
    let radius = (size * 0.24).min(10.0);
    match &mark.sign {
        Sign::Letters(letters) => {
            let (ground, front) = soft(mark.color.rgb, theme.dark);
            let letters = words(letters, size * share(letters), front).semibold();
            tile(letters).radius(radius).background(ground).clip()
        }
        Sign::Drawn(name) => {
            let is_plain = mark.color == GRAY;
            // Without a colour it would only be a gray box.
            let front = if is_plain {
                theme.foreground
            } else {
                mark.color
            };
            let inner = if is_plain && size < 30.0 {
                size * 0.86
            } else {
                size * 0.7
            };
            let sign = gugugaga_kit::element::picture(name, drawing(name), inner).tint(front);
            if is_plain && size < 30.0 {
                return tile(sign);
            }
            tile(sign).radius(radius).background(front.alpha(0.14))
        }
        Sign::Emoji(emoji) => tile(words(emoji, size * 0.7, theme.foreground)),
        Sign::Picture(_) => match picture {
            Some(it) => tile(thumb(Rc::clone(it), size, size)).radius(radius).clip(),
            None => tile(icon("photo", size * 0.7, theme.muted_foreground)),
        },
    }
}

impl Desk {
    /// Looks at all projects, as one that comes or changes can change others.
    pub(super) fn mark_projects(&mut self) {
        self.marks.all = resolve(&self.projects);
        let wanted = self.marks.all.values().filter_map(|it| match &it.sign {
            Sign::Picture(address) => Some(Arc::clone(address)),
            _ => None,
        });
        let wanted: HashSet<Arc<str>> = wanted.collect();
        self.marks.pictures.retain(|it, _| wanted.contains(it));
        for address in wanted {
            self.need_picture(address);
        }
    }

    /// Gets a picture ready. One from the web comes a little later.
    pub(super) fn need_picture(&mut self, address: Arc<str>) {
        if self.marks.pictures.contains_key(&address) {
            return;
        }
        let own = address
            .split_once(";base64,")
            .filter(|it| it.0.starts_with("data:image/"));
        let picture = own.and_then(|it| Thumb::read(&STANDARD.decode(it.1).ok()?, LARGEST));
        self.marks.pictures.insert(Arc::clone(&address), picture);
        if address.starts_with("https://") {
            let request = json!({ "url": &*address });
            let keep = "projectIcons:keep";
            self.client.ask(keep, vec![request], move |desk, place| {
                let place = place.unwrap_or_default();
                let picture = place.as_str().and_then(|it| Thumb::open(it, LARGEST));
                if let Some(known) = desk.marks.pictures.get_mut(&address) {
                    *known = picture;
                }
            });
        }
    }

    pub(super) fn mark_of(&self, project: &str) -> Option<&Mark> {
        self.marks.all.get(project)
    }

    /// What a project is recognized by, in a square of this size.
    pub(super) fn mark(&self, project: &str, size: f64) -> Element {
        let Some(mark) = self.mark_of(project) else {
            return row([]).size(size, size);
        };
        let known = |address: &Arc<str>| self.marks.pictures.get(address)?.as_ref();
        let picture = match &mark.sign {
            Sign::Picture(address) => known(address),
            _ => None,
        };
        if picture.is_none() && matches!(mark.sign, Sign::Picture(_)) {
            // Until it is there, or when it is not to be had, its letters do.
            let name = self.projects.iter().find(|it| it.id == project);
            let letters = letters_of(name.map_or("", |it| it.name.as_str()), &HashSet::new());
            let sign = Sign::Letters(letters);
            let color = Rgba::hex(COLORS[0]);
            return drawn(&self.theme, &Mark { sign, color }, None, size);
        }
        drawn(&self.theme, mark, picture, size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, added: u64, icon: Value, color: &str) -> Project {
        Project::read(&json!({
            "id": name, "displayName": name, "addedAt": added, "badgeColor": color, "repoIcon": icon,
        }))
    }

    #[test]
    fn chooses_letters_as_people_do() {
        let taken = |all: &[&str]| all.iter().map(ToString::to_string).collect::<HashSet<_>>();
        for (name, others, wanted) in [
            ("gugugaga", &[][..], "GU"),
            ("myApp", &[], "MA"),
            ("terraform_modules", &[], "TM"),
            ("customer-onboarding-flow", &[], "CO"),
            ("x", &[], "X"),
            ("next.js", &[], "NE"),
            ("the-platform", &[], "PL"),
            ("web3", &[], "W3"),
            ("dev", &[], "DE"),
            ("gugugaga", &["GU"], "GG"),
            ("gugugaga", &["GU", "GG"], "GA"),
            ("東京", &["東"], "東"),
            ("数据分析平台", &[], "数"),
            ("проект", &[], "П"),
            ("भुगतान-सेवा", &[], "भु"),
            ("ＡＢＣ", &[], "Ａ"),
            ("\u{1112}\u{1161}\u{11ab}글", &[], "한"),
            ("re\u{301}sume\u{301}-builder", &[], "RB"),
            ("~", &[], "?"),
        ] {
            assert_eq!(
                letters_of(name, &taken(others)),
                wanted,
                "{name} {others:?}"
            );
        }
        assert_eq!(clean(" a-b c"), Some("ab".into()));
        assert_eq!(clean("!?"), None);
        for letters in ["WW", "MW", "OI", "W", "東"] {
            assert!(share(letters) <= 0.8, "{letters}");
        }
        assert!(share("WW") < share("OR"));
    }

    #[test]
    fn tells_projects_apart() {
        let gray = "#737373";
        let all = resolve(&[
            project("gugugaga-internal", 2, Value::Null, gray),
            project("gugugaga", 1, Value::Null, gray),
            project(
                "b",
                3,
                json!({ "type": "letters", "text": "OP" }),
                "#ec4899",
            ),
            project("ops", 4, Value::Null, gray),
            project("~", 0, Value::Null, gray),
            project(
                "pic",
                5,
                json!({ "type": "image", "src": "https://x/y.png" }),
                gray,
            ),
            project("r", 6, json!({ "type": "lucide", "name": "Rocket" }), gray),
        ]);
        let is = |name: &str, sign: Sign, color: u32| {
            let color = Rgba::hex(color);
            assert_eq!(all[name], Mark { sign, color }, "{name}");
        };
        let letters = |it: &str| Sign::Letters(it.into());
        is("gugugaga", letters("GU"), 0x8b5cf6);
        // Pink is taken by one that chose it.
        is("gugugaga-internal", letters("GI"), 0xef4444);
        is("ops", letters("OS"), 0xf97316);
        is("~", Sign::Drawn("House".into()), 0x737373);
        is("pic", Sign::Picture("https://x/y.png".into()), 0x737373);
        is("r", Sign::Drawn("Rocket".into()), 0x8b5cf6);
    }

    #[test]
    fn letters_can_be_read_on_every_color() {
        for color in COLORS.into_iter().chain([0x737373, 0, 0xffffff, 0x101010]) {
            for (dark, below) in [(true, 0x353535), (false, 0xeaeaea)] {
                let (ground, front) = soft(Rgb::hex(color), dark);
                let below = Rgb::hex(below);
                let contrast = front.rgb.contrast(ground.over(below));
                assert!(contrast >= 5.9, "{color:06x} {dark} {contrast}");
            }
        }
    }

    #[test]
    fn has_every_drawing() {
        for (name, _) in DRAWINGS {
            let art = String::from_utf8(drawing(name).to_vec()).unwrap();
            assert!(art.contains("/><") || art.contains("<path"), "{name}");
            assert!(
                name == "Folder" || art != String::from_utf8_lossy(&drawing("Folder")),
                "{name}"
            );
        }
    }
}
