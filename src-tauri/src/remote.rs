//! Lets the benchmark (`scripts/bench.py`) drive the app without clicking:
//! with `REVLC_BENCH` set, each line on stdin is a command. Unset, nothing
//! here runs. Only whoever started the process can write to its stdin.
//!
//! On Windows such a run also has its own data (macOS gets a private home
//! folder from the script), and it ends when stdin does.
//!
//! Commands: `open <path or URL>`, `seek <ms>`, `pause` (or play), `stop`
//! (back to Home) and `quit`. Each does what its button, menu item or
//! double-clicked file does, and is marked in the perf log as it arrives.

use std::thread;

use tauri::AppHandle;

use crate::{Play, perf};

fn on() -> bool {
    std::env::var_os("REVLC_BENCH").is_some_and(|v| !v.is_empty())
}

/// Keeps a benchmark run away from the user's ReVLC, which may be open: on
/// Windows the identifier names the data, cache and WebView2 folders and the
/// single-instance lock.
pub fn set_apart(config: &mut tauri::Config) {
    if on() {
        // The script looks for this text in the program before starting it.
        eprintln!("revlc: run by the benchmark, apart from the user's own data");
        if cfg!(windows) {
            config.identifier.push_str(".bench");
        }
    }
}

pub fn start(app: &AppHandle) {
    if !on() {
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
        app.exit(0);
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
