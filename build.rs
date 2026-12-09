fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "PrismDock");
        res.set("FileDescription", "PrismDock — Agentless SSH Server & Docker Monitor");
        res.set("LegalCopyright", "Copyright (c) 2026 fengkaiwen (MIT License)");

        // When cross-compiling from Linux/macOS to x86_64-pc-windows-gnu, point to mingw windres
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
            && std::env::var("HOST")
                .map(|h| !h.contains("windows"))
                .unwrap_or(false)
        {
            res.set_windres_path("x86_64-w64-mingw32-windres");
        }

        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to embed Windows icon resource: {}", e);
        }
    }
}
