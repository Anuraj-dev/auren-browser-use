fn main() {
    for f in ["extension/dist/manifest.json", "extension/dist/background.js"] {
        println!("cargo:rerun-if-changed={f}");
        if !std::path::Path::new(f).is_file() {
            eprintln!("build the extension first: (cd extension && npm install && node build.mjs)");
            std::process::exit(1);
        }
    }
}
