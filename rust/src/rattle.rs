// Normalize a trusted cargo check stream. No execution of mapped projects.
use serde::Deserialize;
use std::io::{self, BufRead, Read, Write};

#[derive(Deserialize)]
#[serde(tag = "reason")]
enum Event {
    #[serde(rename = "compiler-artifact")]
    Artifact { package_id: String, target: Target },
    #[serde(rename = "compiler-message")]
    Diagnostic { message: Diagnostic },
    #[serde(rename = "build-script-executed")]
    Script { package_id: String },
    #[serde(rename = "build-finished")]
    Finish { success: bool },
}

#[derive(Deserialize)]
struct Target {
    name: String,
}

#[derive(Deserialize)]
struct Diagnostic {
    level: String,
}

fn evidence(input: impl Read) -> Option<[u8; 4]> {
    let mut row = [0; 4];
    let mut stream = input.take(32 * 1024 * 1024 + 1);
    let mut line = Vec::new();
    let mut reader = io::BufReader::new(&mut stream);
    while reader.read_until(b'\n', &mut line).ok()? > 0 {
        if row[0] != 0 || !line.ends_with(b"\n") {
            return None;
        }
        match serde_json::from_slice::<Event>(&line).ok()? {
            Event::Artifact { package_id, target } => {
                if package_id.is_empty() || target.name.is_empty() {
                    return None;
                }
                row[2] = 1;
            }
            Event::Script { package_id } if !package_id.is_empty() => {}
            Event::Script { .. } => return None,
            Event::Diagnostic { message } => match message.level.as_str() {
                "error" | "ice" | "failure-note" => row[3] = 1,
                "warning" | "note" | "help" => {}
                _ => return None,
            },
            Event::Finish { success } => {
                row[0] = 1;
                row[1] = u8::from(success);
            }
        }
        line.clear();
    }
    (stream.limit() > 0 && row[0] == 1).then_some(row)
}

pub fn check() -> i32 {
    let Some(row) = evidence(io::stdin().lock()) else {
        eprintln!("incomplete or invalid cargo stream");
        return 2;
    };
    let mut out = io::stdout().lock();
    if out.write_all(&row).and_then(|_| out.flush()).is_err() {
        return 2;
    }
    if row == [1, 1, 1, 0] { 0 } else { 1 }
}
