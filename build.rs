fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/glassbar.ico");
        res.set("ProductName", "WinGlassBar");
        res.set("FileDescription", "WinGlassBar - Lightweight Smoked-Glass Top Status Bar for Windows 11");
        res.set("OriginalFilename", "WinGlassBar.exe");
        res.set("ProductVersion", "1.0.0");
        res.set("FileVersion", "1.0.0.0");
        let _ = res.compile();
    }
}
