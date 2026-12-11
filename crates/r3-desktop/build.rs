fn main() {
    // The library is also built as a DLL (cdylib) because Android needs that
    // crate type. With MinGW, ld would export every symbol from that DLL and
    // fail ("export ordinal too large"). Windows never uses the DLL, so export
    // nothing from it.
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("windows-gnu") {
        println!("cargo:rustc-link-arg-cdylib=-Wl,--exclude-all-symbols");
    }
    tauri_build::build()
}
