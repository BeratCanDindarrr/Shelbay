use std::{fs, path::Path};
fn main() {
    for name in [
        "index.html",
        "ui.js",
        "style.css",
        "workspace.js",
        "editor.js",
        "editor.css",
        "bridge.js",
        "usage.js",
        "usage.css",
        "node_modules/@xterm/xterm/lib/xterm.js",
        "node_modules/@xterm/xterm/css/xterm.css",
        "node_modules/@xterm/addon-fit/lib/addon-fit.js",
    ] {
        println!("cargo:rerun-if-changed={name}");
        let dest = Path::new(".local/frontend").join(name);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(name, dest).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    tauri_build::build()
}
