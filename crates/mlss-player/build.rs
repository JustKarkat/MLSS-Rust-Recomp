//! Links the static library holding the translated C functions (`libmlss.a`).
//!
//! Search order for the directory containing `libmlss.a`:
//!   1. `MLSS_LIB_DIR` environment variable
//!   2. `<workspace>/recomp-mlss/build`
//!   3. `/tmp` (legacy location)
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=MLSS_LIB_DIR");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("MLSS_LIB_DIR") {
        candidates.push(PathBuf::from(d));
    }
    candidates.push(manifest.join("../../recomp-mlss/build"));
    candidates.push(PathBuf::from("/tmp"));

    let dir = candidates
        .iter()
        .find(|d| d.join("libmlss.a").exists())
        .cloned()
        .unwrap_or_else(|| {
            println!(
                "cargo:warning=libmlss.a not found (set MLSS_LIB_DIR); searched: {:?}",
                candidates
            );
            candidates[0].clone()
        });
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=mlss");
    println!("cargo:rerun-if-changed={}", dir.join("libmlss.a").display());
}
