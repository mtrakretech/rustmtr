// Embed rustpake's icon in the exe at build time (Explorer / taskbar / desktop show it).
fn main() {
    println!("cargo:rerun-if-changed=assets/rustpake.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rustpake.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon not embedded: {e}");
        }
    }
}
