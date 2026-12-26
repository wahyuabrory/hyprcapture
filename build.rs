fn main() {
    println!("cargo:rerun-if-changed=assets");
    let ui_access = std::env::var_os("CARGO_FEATURE_UIACCESS").is_some();
    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="{ui_access}"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>"#
    );
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/icon.ico");
    for (name, id) in [("tray-light", "10"), ("tray-dark", "11"), ("tray-light-rec", "12"), ("tray-dark-rec", "13")] {
        r.set_icon_with_id(&format!("assets/{name}.ico"), id);
    }
    r.set("ProductName", "HyprCapture").set("FileDescription", "HyprCapture");
    r.set_manifest(&manifest);
    r.compile_for("hyprcapture").expect("cannot compile the Windows resources");
}
