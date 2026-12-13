//! Build script embedding the Windows application icon and version metadata.

fn main() {
    println!("cargo:rerun-if-changed=assets/notef.ico");
    println!("cargo:rerun-if-changed=assets/notef.rgba");

    #[cfg(target_os = "windows")]
    {
        if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/notef.ico");
            res.set("ProductName", "NoteF");
            res.set(
                "FileDescription",
                "NoteF — Local-First Pure-Rust Markdown Knowledge Workspace",
            );
            res.set("CompanyName", "utiloom.in");
            if let Err(err) = res.compile() {
                println!("cargo:warning=winresource skipped: {err}");
            }
        }
    }
}
