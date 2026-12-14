#![allow(dead_code)]

#[path = "src/export.rs"]
mod export;
#[path = "src/output.rs"]
mod output;

fn main() {
    println!("cargo:rerun-if-changed=src/output.rs");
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
