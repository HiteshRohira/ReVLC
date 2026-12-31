use std::fs;
use std::path::PathBuf;

fn main() {
    generate_bundled_addons();
    check_vlc();
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/late_answers.m");
        cc::Build::new().file("src/late_answers.m").compile("late_answers");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }

    // The linker adds the manifest, not Tauri, which only gives it to the
    // app: without one the test program gets the old common controls, lacks
    // functions Tauri needs, and doesn't start.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("windows/app.manifest");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }
    let attrs = tauri_build::Attributes::new().windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
    tauri_build::try_build(attrs).expect("failed to run build script");
}

/// Stops the build when src-tauri/vlc, which goes into the app, holds other
/// files of VLC's than this version of ReVLC needs: with those of an older
/// one, things like recording don't work, and nothing says why.
fn check_vlc() {
    // Linux uses the system's libVLC.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "linux") {
        return;
    }
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let script_path = manifest_dir.join("../scripts/prepare-libvlc.sh");
    let vlc = manifest_dir.join("vlc");
    println!("cargo:rerun-if-changed={}", script_path.display());
    println!("cargo:rerun-if-env-changed=VLC_VERSION");
    // None, or an empty folder: this build uses a VLC installed elsewhere.
    if fs::read_dir(&vlc).map_or(true, |mut files| files.next().is_none()) {
        return;
    }
    let script = fs::read_to_string(&script_path).unwrap_or_else(|e| panic!("can't read {}: {e}", script_path.display()));
    let wanted = |line_start: &str, end: char| {
        let value = script.lines().find_map(|l| l.strip_prefix(line_start)).and_then(|l| l.split(end).next());
        value.unwrap_or_else(|| panic!("no {line_start} in prepare-libvlc.sh")).to_string()
    };
    let version = std::env::var("VLC_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| wanted("VLC_VERSION=\"${VLC_VERSION:-", '}'));
    let checks = [("VERSION", version), ("PRUNE_VERSION", wanted("PRUNE_VERSION=\"", '"'))];
    for (file, wanted) in checks {
        println!("cargo:rerun-if-changed={}", vlc.join(file).display());
        let found = fs::read_to_string(vlc.join(file)).unwrap_or_default();
        if found.trim() != wanted {
            let found = if found.trim().is_empty() { "nothing" } else { found.trim() };
            panic!(
                "\n\nThe VLC files in src-tauri/vlc are out of date ({file} says {found}, this version of ReVLC needs {wanted}).\n\
                 Run this to replace them, then build again:\n\n    bash scripts/prepare-libvlc.sh\n\n"
            );
        }
    }
}

fn generate_bundled_addons() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let addons_dir = manifest_dir.join("../addons");
    println!("cargo:rerun-if-changed=../addons");

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&addons_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua"))
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                println!("cargo:rerun-if-changed=../addons/{name}");
                files.push((name.to_string(), path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::from("pub const BUNDLED_ADDONS: &[(&str, &str)] = &[\n");
    for (name, path) in files {
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read bundled add-on {}: {e}", path.display()))
            // As on the site: the same file has the same hash everywhere.
            .replace("\r\n", "\n");
        out.push_str(&format!("    ({name:?}, {source:?}),\n"));
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let dest = out_dir.join("bundled_addons.rs");
    if fs::read_to_string(&dest).ok().as_deref() != Some(out.as_str()) {
        fs::write(&dest, out).expect("failed to write bundled_addons.rs");
    }
}
