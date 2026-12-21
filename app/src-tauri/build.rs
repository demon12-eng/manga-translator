fn main() {
    // ONNX Runtime's CoreML code checks the macOS version at run time
    // (`@available`), which calls `__isPlatformVersionAtLeast` from clang's
    // runtime library. Rust does not link that library, so name it here.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let dir = std::process::Command::new("xcrun")
            .args(["clang", "--print-resource-dir"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        match dir.map(|d| std::path::Path::new(&d).join("lib/darwin/libclang_rt.osx.a")) {
            Some(lib) if lib.is_file() => println!("cargo:rustc-link-arg={}", lib.display()),
            _ => println!("cargo:warning=clang's runtime library (libclang_rt.osx.a) was not found; linking may fail"),
        }
    }
    tauri_build::build()
}
