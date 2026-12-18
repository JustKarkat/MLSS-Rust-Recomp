fn main() {
    // Link the static library containing the translated C functions
    println!("cargo:rustc-link-search=native=/tmp");
    println!("cargo:rustc-link-lib=static=mlss");
    println!("cargo:rerun-if-changed=/tmp/libmlss.a");
}