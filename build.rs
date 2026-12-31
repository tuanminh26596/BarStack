fn main() {
    println!("cargo:rerun-if-changed=assets");
    let mut res = winresource::WindowsResource::new();
    // "1" is the id app.rs loads.
    res.set_icon_with_id("assets/barstack.ico", "1").set_manifest_file("assets/app.manifest");
    res.compile().expect("resource compiler (Windows SDK)");
}
