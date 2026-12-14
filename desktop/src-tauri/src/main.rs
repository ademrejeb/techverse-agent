#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The desktop shell deliberately exposes no filesystem, shell or database
// commands to the webview. All agent work goes through the loopback HTTP API,
// which keeps one runtime and one security boundary.
fn main() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("failed to run the TechVerse desktop shell");
}
