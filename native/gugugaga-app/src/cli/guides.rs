//! `gugugaga skills`: guides for agents, always those of the app that will carry out their commands.

const GUIDES: [(&str, &str); 2] = [
    ("gugugaga-cli", include_str!("guides/gugugaga-cli.md")),
    ("orchestration", include_str!("guides/orchestration.md")),
];

pub fn run(words: &[&str], arguments: &[String]) -> i32 {
    // Older guides sent readers to `--reference <page>`.
    let page = arguments
        .iter()
        .position(|it| it == "--reference")
        .and_then(|at| arguments.get(at + 1));
    let name = page.map(String::as_str).or_else(|| words.get(1).copied());
    let guide = GUIDES.iter().find(|it| Some(it.0) == name);
    match (words.first(), guide) {
        (Some(&"get"), Some((_, text))) => println!("{}", text.trim_end()),
        (Some(&"list"), _) => GUIDES.iter().for_each(|it| println!("{}", it.0)),
        _ => {
            eprintln!(
                "Usage: gugugaga skills get <{}>",
                GUIDES.map(|it| it.0).join("|")
            );
            return 1;
        }
    }
    0
}
