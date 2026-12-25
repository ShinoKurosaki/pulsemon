fn main() {
    #[cfg(target_os = "windows")]
    {
        // Embed PerMonitorV2 DPI awareness & Windows 11 compatibility manifest via MSVC linker.
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/app.manifest");
        if let Ok(canon) = manifest.canonicalize() {
            let path_str = canon.to_string_lossy();
            let clean = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
            println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", clean);
            println!("cargo:rerun-if-changed={}", clean);
        }
    }
}
