fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/icon.ico").set("ProductName", "HyprCapture").set("FileDescription", "HyprCapture");
    r.compile().expect("cannot compile the Windows resources");
}
