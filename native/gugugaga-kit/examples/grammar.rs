//! Reads files with a grammar and prints what each part is, to compare with what VS Code's own engine
//! makes of them. `grammar <time|parts> <grammar.json>… -- <file>…`; the first grammar is the one used.

use gugugaga_kit::grammar::{Grammar, State};
use std::time::Instant;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let split = arguments.iter().position(|it| it == "--").expect("no --");
    let read = |it: &String| std::fs::read_to_string(it).unwrap_or_else(|_| panic!("no {it}"));
    let grammars: Vec<serde_json::Value> = arguments[1..split]
        .iter()
        .map(|it| serde_json::from_str(&read(it)).expect("no JSON"))
        .collect();
    let begin = Instant::now();
    let grammar = Grammar::new(&grammars).expect("no grammar");
    let made = begin.elapsed();
    let mut out = String::new();
    for file in &arguments[split + 1..] {
        let text = read(file);
        let begin = Instant::now();
        let (mut state, mut lines, mut slowest): (Option<State>, _, _) = (None, 0, (0, 0));
        for (number, line) in text.split('\n').enumerate() {
            let line = line.trim_end_matches('\r');
            let start = Instant::now();
            let mut parts = Vec::new();
            let after = grammar.line(line, state.as_ref(), |scope, range| {
                parts.push((scope, range))
            });
            slowest = slowest.max((start.elapsed().as_micros(), number + 1));
            lines += 1;
            if arguments[0] == "parts" {
                out += &format!("@{number}\n");
                for (scope, range) in parts {
                    let place = |it: usize| line[..it].encode_utf16().count();
                    let (from, to) = (place(range.start), place(range.end));
                    out += &format!("{from}-{to} {scope:?}\n");
                }
            }
            let Some(after) = after else {
                eprintln!("{file}: gave up in line {}", number + 1);
                break;
            };
            state = Some(after);
        }
        if arguments[0] == "time" {
            let whole = begin.elapsed();
            println!(
                "{file}: made in {made:?}, {lines} lines in {whole:?}, {:.0} µs a line, slowest {} µs in line {}",
                whole.as_micros() as f64 / f64::from(lines),
                slowest.0,
                slowest.1
            );
        }
    }
    print!("{out}");
}
