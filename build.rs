fn main() {
    println!("cargo:rerun-if-changed=assets/fastmeter.manifest");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some()
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && let Ok(cwd) = std::env::current_dir()
    {
        let manifest = cwd.join("assets").join("fastmeter.manifest");
        if manifest.exists() {
            println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
                manifest.display()
            );
        }
    }
}
