fn main() {
    println!("cargo:rerun-if-env-changed=RELEASE_VERSION");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");

    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set_manifest_file("assets/app.manifest");
        if let Ok(ver) = std::env::var("RELEASE_VERSION") {
            let trimmed = ver.trim().trim_start_matches('v');
            if !trimmed.is_empty() {
                res.set("FileVersion", trimmed);
                res.set("ProductVersion", trimmed);
            }
        }
        res.compile().expect("failed to compile Windows resources");
    }
}
