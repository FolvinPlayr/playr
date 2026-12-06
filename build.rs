fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/icons/icon.ico");
    println!("cargo:rerun-if-changed=assets/skins");

    // The Bog skins' art comes from someone else's texture packs and isn't in the repo: build
    // them in only when assets/skins/ is there, otherwise the app only has the Playr look.
    println!("cargo::rustc-check-cfg=cfg(bog_art)");
    if std::path::Path::new("assets/skins/bog/panel.png").exists() {
        println!("cargo:rustc-cfg=bog_art");
    }

    // Give the Windows executable its icon.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icons/icon.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=couldn't embed the icon: {e}");
        }
    }
}
