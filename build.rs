fn main() {
    println!("cargo:rerun-if-changed=assets");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/icon.ico");
    for (name, id) in [("tray-light", "10"), ("tray-dark", "11"), ("tray-light-rec", "12"), ("tray-dark-rec", "13")] {
        r.set_icon_with_id(&format!("assets/{name}.ico"), id);
    }
    r.set("ProductName", "HyprCapture").set("FileDescription", "HyprCapture");
    r.compile().expect("cannot compile the Windows resources");
}
