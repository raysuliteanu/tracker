#![allow(dead_code)]

#[path = "../tracker-app/src/export.rs"]
mod export;
#[path = "src/output.rs"]
mod output;

fn main() {
    emit_git_sha();
    println!("cargo:rerun-if-changed=src/output.rs");
    println!("cargo:rerun-if-changed=../tracker-app/src/export.rs");
    let schema = output::document_schema();
    let json = serde_json::to_string_pretty(&schema)
        .unwrap_or_else(|error| panic!("schema should serialize: {error}"));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("docs/json-schema.json");
    std::fs::write(&path, format!("{json}\n"))
        .unwrap_or_else(|error| panic!("JSON schema should be written: {error}"));
    let export_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("docs/export-schema.json");
    let export_schema = export::export_schema();
    let export_json = serde_json::to_string_pretty(&export_schema)
        .unwrap_or_else(|error| panic!("export schema should serialize: {error}"));
    std::fs::write(export_path, format!("{export_json}\n"))
        .unwrap_or_else(|error| panic!("export schema should be written: {error}"));
}

fn emit_git_sha() {
    let sha = std::env::var("GITHUB_SHA")
        .ok()
        .map(|sha| sha[..7.min(sha.len())].to_string())
        .or_else(|| {
            std::process::Command::new("git")
                .args(["rev-parse", "--short", "HEAD"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|sha| sha.trim().to_string())
                .filter(|sha| !sha.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=GIT_SHA={sha}");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/");
}
