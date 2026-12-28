// The icon is resource 1: GPUI loads that one for its windows. The manifest is embedded by GPUI itself
// (gpui_platform_windows): per-monitor DPI v2 and Windows 10 compatibility as the C# version declared, plus Common Controls 6.
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=nitid.rc");
    println!("cargo::rerun-if-changed=../../app.ico");
    embed_resource::compile("nitid.rc", embed_resource::NONE).manifest_required().unwrap();
}
