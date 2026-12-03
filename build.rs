//! Embeds the app icon into hscope.exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/hscope.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/hscope.ico");
        res.compile().expect("embedding the app icon (needs the Windows SDK's rc.exe)");
    }
}
