#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The desktop shell deliberately exposes no filesystem, shell or database
// commands to the webview. All agent work goes through the loopback HTTP API,
// which keeps one runtime and one security boundary. The two narrow helpers
// below only read the local API token path and the launch directory so a fresh
// desktop install connects without manual copy/paste.
#[tauri::command]
fn local_api_token() -> Option<String> {
    if let Ok(token) = std::env::var("TECHVERSE_AGENT_TOKEN") {
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(token);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(home) = std::env::var("TV_HOME") {
        candidates.push(std::path::PathBuf::from(home).join("server.token"));
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        candidates.push(
            std::path::PathBuf::from(appdata)
                .join("techverse")
                .join("techverse-agent")
                .join("data")
                .join("server.token"),
        );
    }
    if let Ok(data_home) = std::env::var("XDG_DATA_HOME") {
        candidates.push(
            std::path::PathBuf::from(data_home)
                .join("techverse-agent")
                .join("server.token"),
        );
    }
    for path in candidates {
        if let Ok(token) = std::fs::read_to_string(path) {
            let token = token.trim().to_string();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    None
}

#[tauri::command]
fn pick_folder() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Choose a project folder")
        .pick_folder()
        .map(|path| path.display().to_string())
}

#[tauri::command]
fn local_workspace() -> Option<String> {
    std::env::current_dir()
        .ok()
        .map(|path| path.display().to_string())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![local_api_token, local_workspace, pick_folder])
        .run(tauri::generate_context!())
        .expect("failed to run the TechVerse desktop shell");
}
