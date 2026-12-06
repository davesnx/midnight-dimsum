use std::path::Path;
use std::{env, fs};

use midnight_dimsum::Transform;
use serde_json::Value;

struct Change {
    name: String,
    page: bool,
    transforms: Vec<&'static str>,
    before: String,
    after: String,
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let (before, after, held_out) = match &args[..] {
        [b, a] => (b, a, String::new()),
        [b, a, h] => (
            b,
            a,
            fs::read_to_string(h).unwrap_or_else(|e| panic!("{h}: {e}")),
        ),
        _ => {
            eprintln!("usage: changed BEFORE AFTER [HELD_OUT]");
            std::process::exit(2);
        }
    };
    let held_out: Vec<&str> = held_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let (before, after) = (Path::new(before), Path::new(after));
    let mut names: Vec<String> = fs::read_dir(before)
        .unwrap_or_else(|e| panic!("{}: {e}", before.display()))
        .filter_map(|e| {
            let p = e.unwrap().path();
            (p.extension()? == "json")
                .then(|| p.file_stem().unwrap().to_string_lossy().into_owned())
        })
        .collect();
    names.sort();
    let mut pages = 0;
    let mut changes = Vec::new();
    for name in &names {
        let jb = read_json(&before.join(format!("{name}.json")));
        let ja = read_json(&after.join(format!("{name}.json")));
        let page = jb["features"]["isPage"].as_f64().is_some_and(|v| v != 0.0);
        pages += usize::from(page);
        let transforms: Vec<_> = Transform::ALL
            .iter()
            .map(|t| t.id())
            .filter(|id| {
                let file = format!("{name}.{id}.pam");
                fs::read(before.join(&file)).ok() != fs::read(after.join(&file)).ok()
            })
            .collect();
        let note = |j: &Value| {
            j["results"]["textInvert"]["note"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        };
        let (nb, na) = (note(&jb), note(&ja));
        if !transforms.is_empty() || nb != na {
            changes.push(Change {
                name: name.clone(),
                page,
                transforms,
                before: nb,
                after: na,
            });
        }
    }
    let (held, tuned): (Vec<_>, Vec<_>) = changes
        .iter()
        .partition(|c| held_out.contains(&c.name.as_str()));
    println!(
        "images {}, pages {pages}, changed {} (tuning {}, held-out {})",
        names.len(),
        changes.len(),
        tuned.len(),
        held.len()
    );
    for (title, list) in [("tuning", tuned), ("held-out", held)] {
        println!("\n{title}: {} changed", list.len());
        for c in list {
            println!("{} page={} pam={:?}", c.name, c.page, c.transforms);
            println!("   {}\n-> {}", c.before, c.after);
        }
    }
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
