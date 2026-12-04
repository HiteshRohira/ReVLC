//! Windows WebView2 configuration and memory-lifecycle helpers.
//!
//! Keeps Windows-specific WebView2 tuning isolated so cross-platform code stays
//! clean:
//! - Consistent Chromium browser flags across all windows (shared environment,
//!   disabled non-essential browser services, disabled WebGL / HTML5 video / GPU
//!   rasterization while preserving DirectComposition GPU compositing & transparency
//!   over the native D3D11 video HWND).
//! - `ICoreWebView2_19::SetMemoryUsageTargetLevel(LOW)` when a window is
//!   minimized, idle on Home, or closing, restoring `NORMAL` during active
//!   playback / focus so seek and UI interactions stay completely smooth.
//! - `ICoreWebView2_3::TrySuspend` / `Resume` for minimized idle windows so a
//!   minimized Home window releases renderer/compositor memory cleanly without
//!   ever interrupting background audio/video playback.
//! - Dedicated per-window renderer processes (default Chromium site-instance
//!   isolation) so closing a secondary window kills its renderer process and
//!   immediately drops its GPU command-buffer channel in `wv2_gpu`.

use tauri::{AppHandle, Manager};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, ICoreWebView2_3,
    ICoreWebView2_19, ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings5, ICoreWebView2Settings6,
};
use webview2_com::TrySuspendCompletedHandler;
use windows::core::Interface;

/// Additional Chromium/WebView2 arguments on Windows:
/// - Keeps wry's default UI/SmartScreen disables.
/// - Disables `CalculateNativeWinOcclusion` (which otherwise stalls the first
///   compositor frame by ~300 ms on startup) and non-essential browser services.
/// - Disables unused WebGL and HTML5 accelerated video decode/encode (all video
///   renders natively via libVLC on `ReVLCVideo` HWND; keeps GPU rasterization
///   and DirectComposition compositing enabled so closed-window GPU memory is
///   reclaimed cleanly and alpha transparency over native video works).
/// - Preserves any user/QA `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`.
pub fn additional_browser_args() -> String {
    let base = concat!(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,",
        "CalculateNativeWinOcclusion,Translate,OptimizationHints,MediaRouter ",
        "--disable-background-networking --disable-component-update --disable-sync ",
        "--no-first-run ",
        "--disable-webgl --disable-webgl2 ",
        "--disable-accelerated-video-decode --disable-accelerated-video-encode"
    );
    match std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS") {
        Ok(extra) if !extra.trim().is_empty() => format!("{base} {extra}"),
        _ => base.to_string(),
    }
}

/// Turns off browser-only behaviors in WebView2: accelerator keys (F5, Ctrl+R,
/// Ctrl+P, Ctrl+F, F7), autofill, pinch zoom, and swipe navigation.
pub fn quiet(webview: &tauri::Webview) {
    let _ = webview.with_webview(|wv| unsafe {
        let Ok(settings) = wv.controller().CoreWebView2().and_then(|core| core.Settings()) else {
            return;
        };
        if let Ok(s) = settings.cast::<ICoreWebView2Settings3>() {
            let _ = s.SetAreBrowserAcceleratorKeysEnabled(false);
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = s.SetIsGeneralAutofillEnabled(false);
            let _ = s.SetIsPasswordAutosaveEnabled(false);
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings5>() {
            let _ = s.SetIsPinchZoomEnabled(false);
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings6>() {
            let _ = s.SetIsSwipeNavigationEnabled(false);
        }
    });
}

/// Requests `LOW` or `NORMAL` memory target level via `ICoreWebView2_19`.
/// When transitioning to `NORMAL`, also calls `ICoreWebView2_3::Resume` in case
/// the window was suspended while minimized. When transitioning to `LOW`,
/// pulses `NORMAL → LOW` if `force_pulse` is true so Chromium fires a fresh
/// memory-pressure purge even if the webview was already in `LOW`.
pub fn set_memory_low(webview: &tauri::Webview, low: bool, force_pulse: bool) {
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        if !low
            && let Ok(v3) = core.cast::<ICoreWebView2_3>()
        {
            let _ = v3.Resume();
        }
        if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
            if low {
                if force_pulse {
                    let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
                }
                let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            } else {
                let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            }
        }
    });
}

/// Sets controller visibility, memory target, and optional `TrySuspend` / `Resume`
/// together (used on minimize / restore so Chromium releases swapchain, Skia, and
/// renderer memory immediately when a window is minimized).
pub fn set_visible_and_memory(webview: &tauri::Webview, visible: bool, low_memory: bool, suspend_if_hidden: bool) {
    let _ = webview.with_webview(move |wv| unsafe {
        let controller = wv.controller();
        if visible {
            if let Ok(core) = controller.CoreWebView2() {
                if let Ok(v3) = core.cast::<ICoreWebView2_3>() {
                    let _ = v3.Resume();
                }
                if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
                    let level = if low_memory {
                        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                    } else {
                        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                    };
                    let _ = v19.SetMemoryUsageTargetLevel(level);
                }
            }
            let _ = controller.SetIsVisible(true);
        } else {
            let _ = controller.SetIsVisible(false);
            if let Ok(core) = controller.CoreWebView2() {
                if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
                    let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
                    let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
                }
                if suspend_if_hidden
                    && let Ok(v3) = core.cast::<ICoreWebView2_3>()
                {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = v3.TrySuspend(&handler);
                }
            }
        }
    });
}

/// Convenience helper for setting `LOW` / `NORMAL` memory usage on a window's
/// primary webview by label. Pulses `NORMAL → LOW` when entering `LOW` (e.g.
/// when stopping playback and returning to Home) so GPU/V8 caches flush promptly.
pub fn set_label_memory_low(app: &AppHandle, label: &str, low: bool) {
    if let Some(wv) = app.get_webview(label) {
        set_memory_low(&wv, low, low);
    }
}

/// Responds to window resize (including Windows `SIZE_MINIMIZED` → `0×0` and
/// restore) by toggling controller visibility, memory target level, and
/// `TrySuspend` (idle minimized windows only — playing windows stay unsuspended).
pub fn on_resized(window: &tauri::Window, size: tauri::PhysicalSize<u32>, active_playback: bool) {
    let Some(wv) = window.app_handle().get_webview(window.label()) else {
        return;
    };
    let minimized = (size.width == 0 && size.height == 0) || window.is_minimized().unwrap_or(false);
    if minimized {
        set_visible_and_memory(&wv, false, true, !active_playback);
    } else {
        // Keep LOW memory target while idle on Home; use NORMAL during active playback.
        set_visible_and_memory(&wv, true, !active_playback, false);
    }
}

/// Responds to focus changes: active playing focused windows run in `NORMAL`;
/// unfocused or idle Home windows stay in `LOW` to keep renderer + GPU caches lean.
pub fn on_focused(window: &tauri::Window, focused: bool, active_playback: bool) {
    let Some(wv) = window.app_handle().get_webview(window.label()) else {
        return;
    };
    if window.is_minimized().unwrap_or(false) {
        set_visible_and_memory(&wv, false, true, !active_playback);
    } else {
        set_memory_low(&wv, !(focused && active_playback), false);
    }
}

/// Prepares a closing secondary window for destruction: hides it immediately,
/// marks its WebView2 controller invisible, and drops it to `LOW` memory target
/// before `window.destroy()` tears down the controller and renderer process.
pub fn prepare_close(window: &tauri::Window) {
    let _ = window.hide();
    if let Some(wv) = window.app_handle().get_webview(window.label()) {
        set_visible_and_memory(&wv, false, true, false);
    }
}

/// Triggers a fresh `NORMAL → LOW` memory trim on remaining idle/non-playing
/// WebView2 instances after a secondary window closes or after startup settles.
pub fn trim_idle_windows(app: &AppHandle, busy_labels: &[String]) {
    for (label, wv) in app.webviews() {
        if !busy_labels.iter().any(|b| b == &label) {
            set_memory_low(&wv, true, true);
        }
    }
}
