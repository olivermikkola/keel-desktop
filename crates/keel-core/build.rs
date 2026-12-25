//! Puts the scan reader inside the program when its files are there. It never
//! downloads anything: `scripts/fetch-scan-reader.sh` does that.
use std::path::Path;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(scan_reader)");
    println!("cargo:rerun-if-env-changed=KEEL_REQUIRE_SCAN_READER");
    let files = ["find-lines.onnx", "read-line.onnx"].map(|name| format!("scan-reader/{name}"));
    for file in &files {
        println!("cargo:rerun-if-changed={file}");
    }
    if files.iter().all(|file| Path::new(file).is_file()) {
        println!("cargo:rustc-cfg=scan_reader");
    } else if std::env::var_os("KEEL_REQUIRE_SCAN_READER").is_some() {
        panic!("The scan reader is missing. Run scripts/fetch-scan-reader.sh first.");
    } else {
        println!("cargo:warning=Built without the scan reader. Run scripts/fetch-scan-reader.sh to include it.");
    }
}
