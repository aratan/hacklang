fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // Export the runtime's #[no_mangle] C ABI symbols so dlopen()'d
        // Cranelift objects can resolve them from the hl host executable.
        if std::env::var("HACKLANG_DIRECT_LINKER").ok().as_deref() == Some("1") {
            println!("cargo:rustc-link-arg-bins=--export-dynamic");
        } else {
            println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic");
        }
    }
}
