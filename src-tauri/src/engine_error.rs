//! What the page shown when libVLC can't start offers: details to send with
//! a report, and another try.

use tauri::{AppHandle, Manager, State as Managed};

use crate::{Players, messages};

/// The version, the system and the error, for a report. The user's folder is
/// written as `~`, as it holds their name.
#[tauri::command]
pub fn engine_details(app: AppHandle, players: Managed<'_, Players>) -> String {
    let error = players.0.as_ref().err().map(|e| messages::mask(e)).unwrap_or_default();
    let home = app.path().home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    details(&app.package_info().version.to_string(), &system(), &error, &home)
}

fn details(version: &str, system: &str, error: &str, home: &str) -> String {
    let error = if home.len() > 1 { error.replace(home, "~") } else { error.to_string() };
    format!("ReVLC {version}\n{system}, {}\nThe playback engine couldn't start: {error}", std::env::consts::ARCH)
}

#[cfg(any(target_os = "macos", windows))]
fn system() -> String {
    let machine = crate::machine::info();
    let name = if cfg!(windows) { "Windows" } else { "macOS" };
    format!("{name} {} ({})", machine.os_version, machine.os_build)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="));
    name.map_or_else(|| "Linux".into(), |n| n.trim_matches('"').to_string())
}

/// Opens ReVLC again: the engine is only loaded as it starts.
#[tauri::command]
pub fn engine_retry(app: AppHandle) {
    app.request_restart();
}

#[cfg(test)]
mod tests {
    #[test]
    fn details_leave_out_the_users_folder() {
        let text = super::details("1.2.3", "macOS 15.2 (24C101)", "Couldn't load /Users/ann/ReVLC/libvlc.dylib", "/Users/ann");
        assert!(text.starts_with("ReVLC 1.2.3\nmacOS 15.2 (24C101), "));
        assert!(text.ends_with("Couldn't load ~/ReVLC/libvlc.dylib"));
    }
}
