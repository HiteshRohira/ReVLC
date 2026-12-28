use std::fs;
use std::path::PathBuf;

fn main() {
    generate_bundled_addons();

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
            .unwrap_or_else(|e| panic!("failed to read bundled add-on {}: {e}", path.display()));
        out.push_str(&format!("    ({name:?}, {source:?}),\n"));
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("bundled_addons.rs"), out).expect("failed to write bundled_addons.rs");
}
