//! Platforms with no system media controls here (Linux).

use std::time::Duration;

use tauri::AppHandle;

pub const REFRESH: Option<Duration> = None;

pub fn name_app() {}

pub fn load() -> Result<(), String> {
    Err("not on this system".into())
}

pub fn show(_: &AppHandle, _: super::Now) {}

pub fn clear(_: &AppHandle) {}
