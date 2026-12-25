//! Lets the benchmark (`scripts/bench.py`) drive the app without clicking:
//! with `REVLC_BENCH` set, each line on stdin is a command. Unset, nothing
//! here runs. Only whoever started the process can write to its stdin.
//!
//! Commands: `open <path or URL>`, `seek <ms>`, `pause` (or play), `stop`
//! (back to Home) and `quit`. Each does what its button, menu item or
//! double-clicked file does, and is marked in the perf log as it arrives.

use std::thread;

use tauri::AppHandle;

use crate::{Play, perf};

pub fn start(app: &AppHandle) {
    if std::env::var_os("REVLC_BENCH").is_none_or(|v| v.is_empty()) {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let (command, arg) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            perf::mark(&format!("bench_{command}"), None, serde_json::Value::Null);
            if let Err(e) = run(&app, command, arg) {
                eprintln!("revlc: {command}: {e}");
            }
        }
    });
}

fn run(app: &AppHandle, command: &str, arg: &str) -> Result<(), String> {
    if command == "quit" {
        app.exit(0);
        return Ok(());
    }
    let shared = crate::shared_of(app).ok_or("still starting")?;
    if command == "open" {
        return crate::open_routed(app, &shared, None, vec![arg.into()], Play::Any, Vec::new()).map(|_| ());
    }
    let session = shared.target_session().ok_or("no window")?;
    match command {
        "seek" => crate::seek_now(&session, arg.parse().map_err(|_| "not a number")?),
        "pause" => crate::toggle_pause_now(&session)?,
        "stop" => session.stop(),
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
