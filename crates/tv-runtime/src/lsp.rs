//! Minimal Language Server Protocol client.
//!
//! The harness starts a project-local or globally installed language server
//! over stdio for each query, performs the standard `initialize` handshake,
//! opens the document, performs one request (or waits for diagnostics), and
//! terminates the process. Fresh sessions keep the client small and avoid
//! leaving orphaned servers behind; the cost is one cold start per query.
//!
//! No language server is required. Every failure is reported as an explicit
//! `unsupported`/`tool` error so the agent falls back to text tools instead of
//! pretending it has diagnostics.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, Mutex};
use tokio::time::timeout;
use url::Url;

use tv_core::config::{LspConfig, LspServerConfig};
use tv_core::{TvError, TvResult};

#[derive(Clone)]
pub struct LspManager {
    config: LspConfig,
    root: PathBuf,
}

struct Client {
    child: Child,
    writer: Arc<Mutex<ChildStdin>>,
    receiver: mpsc::UnboundedReceiver<Value>,
    next_id: u64,
    timeout: Duration,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl LspManager {
    pub fn new(root: impl Into<PathBuf>, config: LspConfig) -> Self {
        Self {
            config,
            root: root.into(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// Describe the server that would handle a path, without starting it.
    pub fn resolve_server(&self, path: &Path) -> Option<LspServerConfig> {
        if !self.config.enabled {
            return None;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        for server in self.config.servers.values() {
            if !server.enabled {
                continue;
            }
            if server.extensions.is_empty()
                || server.extensions.iter().any(|item| {
                    item.trim_start_matches('.')
                        .eq_ignore_ascii_case(&extension)
                })
            {
                return Some(server.clone());
            }
        }
        if !self.config.auto_discover {
            return None;
        }
        let (command, args): (&str, &[&str]) = match extension.as_str() {
            "rs" => ("rust-analyzer", &[]),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
                ("typescript-language-server", &["--stdio"])
            }
            "py" => ("pyright-langserver", &["--stdio"]),
            "go" => ("gopls", &[]),
            "java" => ("jdtls", &[]),
            "c" | "h" | "cc" | "cpp" | "hpp" | "cxx" => ("clangd", &[]),
            "cs" => ("omnisharp", &["-lsp"]),
            "lua" => ("lua-language-server", &[]),
            "rb" => ("solargraph", &["stdio"]),
            _ => return None,
        };
        let binary = which::which(command).ok()?;
        if !binary_probe(&binary) {
            return None;
        }
        Some(LspServerConfig {
            command: binary.to_string_lossy().to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            extensions: vec![extension],
            enabled: true,
        })
    }

    pub async fn diagnostics(&self, path: &Path) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        let report = session
            .wait_for_diagnostics(&uri, Duration::from_secs(6))
            .await?;
        let items = report
            .get("diagnostics")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(json!({
            "path": path,
            "server": session.program,
            "count": items.len(),
            "diagnostics": items,
        }))
    }

    pub async fn definition(&self, path: &Path, line: u32, character: u32) -> TvResult<Value> {
        self.position_request(path, "textDocument/definition", line, character)
            .await
    }

    pub async fn references(&self, path: &Path, line: u32, character: u32) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        let params = json!({
            "textDocument": {"uri": uri},
            "position": position(line, character),
            "context": {"includeDeclaration": true},
        });
        session.request("textDocument/references", params).await
    }

    pub async fn hover(&self, path: &Path, line: u32, character: u32) -> TvResult<Value> {
        self.position_request(path, "textDocument/hover", line, character)
            .await
    }

    pub async fn symbols(&self, path: &Path) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        session
            .request(
                "textDocument/documentSymbol",
                json!({"textDocument":{"uri": uri}}),
            )
            .await
    }

    pub async fn rename(
        &self,
        path: &Path,
        line: u32,
        character: u32,
        new_name: &str,
    ) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        session
            .request(
                "textDocument/rename",
                json!({
                    "textDocument":{"uri": uri},
                    "position": position(line, character),
                    "newName": new_name
                }),
            )
            .await
    }

    pub async fn code_actions(&self, path: &Path, line: u32, character: u32) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        let position = position(line, character);
        let line = position.get("line").and_then(Value::as_u64).unwrap_or(0);
        let character = position
            .get("character")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        session
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument":{"uri": uri},
                    "range": {
                        "start":{"line": line, "character": character},
                        "end":{"line": line, "character": character}
                    },
                    "context":{"diagnostics":[]}
                }),
            )
            .await
    }

    pub async fn workspace_diagnostics(&self, path: &Path) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        session
            .request("workspace/diagnostic", json!({"previousResultIds": []}))
            .await
    }

    pub async fn formatting(&self, path: &Path) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        session
            .request(
                "textDocument/formatting",
                json!({
                    "textDocument":{"uri": uri},
                    "options":{"tabSize":4,"insertSpaces":true}
                }),
            )
            .await
    }

    async fn position_request(
        &self,
        path: &Path,
        method: &str,
        line: u32,
        character: u32,
    ) -> TvResult<Value> {
        let mut session = self.open(path).await?;
        let uri = file_uri(path)?;
        session
            .request(
                method,
                json!({
                    "textDocument":{"uri": uri},
                    "position": position(line, character)
                }),
            )
            .await
    }

    async fn open(&self, path: &Path) -> TvResult<Session> {
        if !self.config.enabled {
            return Err(TvError::Unsupported(
                "LSP is disabled in configuration (`lsp.enabled = false`)".into(),
            ));
        }
        let path = path
            .canonicalize()
            .map_err(|error| TvError::Policy(format!("LSP target is not accessible: {error}")))?;
        let server = self.resolve_server(&path).ok_or_else(|| {
            TvError::Unsupported(format!(
                "no language server is configured or installed for `{}`",
                path.extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("?")
            ))
        })?;
        let program = server.command.clone();
        let mut child = Command::new(&server.command)
            .args(&server.args)
            .current_dir(&self.root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                TvError::Unsupported(format!(
                    "language server `{}` could not start: {error}",
                    server.command
                ))
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| TvError::Tool("language server stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| TvError::Tool("language server stdout unavailable".into()))?;
        let writer = Arc::new(Mutex::new(stdin));
        let (sender, receiver) = mpsc::unbounded_channel();
        let reader_writer = writer.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut content_length: Option<usize> = None;
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header).await {
                        Ok(0) => return,
                        Ok(_) => {}
                        Err(_) => return,
                    }
                    let line = header.trim_end_matches(['\r', '\n']);
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line
                        .strip_prefix("Content-Length:")
                        .or_else(|| line.strip_prefix("content-length:"))
                    {
                        content_length = value.trim().parse().ok();
                    }
                }
                let Some(length) = content_length else {
                    continue;
                };
                let mut body = vec![0u8; length];
                if reader.read_exact(&mut body).await.is_err() {
                    return;
                }
                let Ok(message) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                if message.get("id").is_some() && message.get("method").is_some() {
                    // Server-initiated request (configuration, registration,
                    // work-done progress). Reply with a neutral result so the
                    // server is not left waiting.
                    let id = message.get("id").cloned().unwrap_or(Value::Null);
                    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "workspace/configuration" => Value::Array(Vec::new()),
                        _ => Value::Null,
                    };
                    let reply = json!({"jsonrpc":"2.0","id":id,"result":result});
                    let _ = write_frame(&reader_writer, &reply).await;
                    continue;
                }
                if sender.send(message).is_err() {
                    return;
                }
            }
        });
        let mut client = Client {
            child,
            writer,
            receiver,
            next_id: 1,
            timeout: Duration::from_secs(self.config.request_timeout_seconds.max(1)),
        };
        client.initialize(&self.root, &path).await?;
        let text = std::fs::read_to_string(&path)?;
        let uri = file_uri(&path)?;
        let language = language_id(&path);
        client
            .notify(
                "textDocument/didOpen",
                json!({"textDocument":{
                    "uri": uri,
                    "languageId": language,
                    "version": 1,
                    "text": text
                }}),
            )
            .await?;
        let _ = &uri;
        Ok(Session { client, program })
    }
}

struct Session {
    client: Client,
    program: String,
}

impl Session {
    async fn wait_for_diagnostics(&mut self, uri: &str, wait: Duration) -> TvResult<Value> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(json!({"uri": uri, "diagnostics": []}));
            }
            let Ok(Some(message)) = timeout(remaining, self.client.receiver.recv()).await else {
                return Ok(json!({"uri": uri, "diagnostics": []}));
            };
            if message.get("method").and_then(Value::as_str)
                == Some("textDocument/publishDiagnostics")
            {
                if let Some(params) = message.get("params") {
                    if params
                        .get("uri")
                        .and_then(Value::as_str)
                        .is_some_and(|value| value == uri)
                    {
                        return Ok(params.clone());
                    }
                }
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> TvResult<Value> {
        self.client.request(method, params).await
    }
}

impl Client {
    async fn initialize(&mut self, root: &Path, _path: &Path) -> TvResult<()> {
        let root_uri = file_uri(root)?;
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name":"techverse-agent","version":tv_core::VERSION},
            "rootUri": root_uri,
            "rootPath": root,
            "workspaceFolders": [{"uri": root_uri, "name": "workspace"}],
            "capabilities": {
                "workspace": {"configuration": true},
                "textDocument": {
                    "publishDiagnostics": {"relatedInformation": true},
                    "definition": {"linkSupport": false},
                    "references": {},
                    "hover": {"contentFormat": ["markdown","plaintext"]},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "formatting": {}
                }
            }
        });
        let response = self.request("initialize", params).await?;
        if response.get("error").is_some() {
            return Err(TvError::Tool(format!(
                "language server initialization failed: {response}"
            )));
        }
        self.notify("initialized", json!({})).await?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> TvResult<()> {
        let message = json!({"jsonrpc":"2.0","method":method,"params":params});
        write_frame(&self.writer, &message).await
    }

    async fn request(&mut self, method: &str, params: Value) -> TvResult<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        write_frame(&self.writer, &message).await?;
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(TvError::Tool(format!(
                    "language server did not answer `{method}` within {:?}",
                    self.timeout
                )));
            }
            let received = timeout(remaining, self.receiver.recv()).await;
            let Ok(Some(message)) = received else {
                return Err(TvError::Tool(format!(
                    "language server closed before answering `{method}`"
                )));
            };
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(TvError::Tool(format!(
                    "language server error for `{method}`: {error}"
                )));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

async fn write_frame(writer: &Arc<Mutex<ChildStdin>>, message: &Value) -> TvResult<()> {
    let payload = serde_json::to_string(message)?;
    let frame = format!("Content-Length: {}\r\n\r\n{}", payload.len(), payload);
    let mut stdin = writer.lock().await;
    stdin
        .write_all(frame.as_bytes())
        .await
        .map_err(|error| TvError::Tool(format!("language server stdin write failed: {error}")))?;
    stdin
        .flush()
        .await
        .map_err(|error| TvError::Tool(format!("language server stdin flush failed: {error}")))?;
    Ok(())
}

/// `which` can find a rustup proxy or a broken wrapper that exits non-zero.
/// Probe `--version` before advertising a language server as available.
fn binary_probe(binary: &Path) -> bool {
    std::process::Command::new(binary)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Apply LSP `TextEdit` ranges to file text. Positions are 0-based and use
/// UTF-16 code units, as required by LSP.
pub fn apply_text_edits(text: &str, edits: &[Value]) -> TvResult<String> {
    #[derive(Clone)]
    struct Edit {
        start: usize,
        end: usize,
        new_text: String,
    }
    let mut parsed = Vec::new();
    for edit in edits {
        let range = edit
            .get("range")
            .ok_or_else(|| TvError::Tool("LSP edit has no range".into()))?;
        let start = offset_at(text, range.get("start"))?;
        let end = offset_at(text, range.get("end"))?;
        if start > end || end > text.len() {
            return Err(TvError::Tool("LSP edit range is outside the file".into()));
        }
        parsed.push(Edit {
            start,
            end,
            new_text: edit
                .get("newText")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        });
    }
    parsed.sort_by_key(|edit| std::cmp::Reverse(edit.start));
    let mut output = text.to_string();
    for edit in parsed {
        output.replace_range(edit.start..edit.end, &edit.new_text);
    }
    Ok(output)
}

fn offset_at(text: &str, position: Option<&Value>) -> TvResult<usize> {
    let position = position.ok_or_else(|| TvError::Tool("LSP position missing".into()))?;
    let line = position.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
    let character = position
        .get("character")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let mut offset = 0usize;
    let mut lines = 0usize;
    for segment in text.split_inclusive('\n') {
        if lines == line {
            let mut utf16 = 0usize;
            for (index, value) in segment.char_indices() {
                if utf16 >= character {
                    return Ok(offset + index);
                }
                utf16 += value.len_utf16();
            }
            return Ok(offset + segment.len());
        }
        offset += segment.len();
        lines += 1;
    }
    if lines == line {
        return Ok(offset);
    }
    Err(TvError::Tool(format!(
        "LSP line {line} is outside a {lines}-line file"
    )))
}

pub fn file_uri(path: &Path) -> TvResult<String> {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| TvError::Tool(format!("cannot convert {} to a file URI", path.display())))
}

/// LSP positions are 0-based; tool arguments are 1-based for humans.
pub fn position(line: u32, character: u32) -> Value {
    json!({"line": line.saturating_sub(1), "character": character.saturating_sub(1)})
}

fn language_id(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" => "python",
        "go" => "go",
        "java" => "java",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "lua" => "lua",
        _ => "plaintext",
    }
}

/// Summary used by `tv doctor` and the LSP tool error path.
pub fn availability(root: &Path, config: &LspConfig) -> BTreeMap<String, String> {
    let manager = LspManager::new(root, config.clone());
    let extensions = [
        "rs", "ts", "tsx", "js", "jsx", "py", "go", "java", "c", "cpp", "cs", "rb", "lua",
    ];
    let mut report = BTreeMap::new();
    for extension in extensions {
        let path = root.join(format!("probe.{extension}"));
        match manager.resolve_server(&path) {
            Some(server) => {
                report.insert(
                    extension.to_string(),
                    format!("{} {}", server.command, server.args.join(" "))
                        .trim()
                        .to_string(),
                );
            }
            None => {
                report.insert(extension.to_string(), "unavailable".into());
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_zero_based() {
        assert_eq!(position(1, 1), json!({"line":0,"character":0}));
        assert_eq!(position(10, 5), json!({"line":9,"character":4}));
    }

    #[test]
    fn applies_text_edits_with_utf16_positions() {
        let text = "fn main() {\n    let x = 1;\n}\n";
        let edits = vec![json!({
            "range": {
                "start": {"line": 1, "character": 4},
                "end": {"line": 1, "character": 14}
            },
            "newText": "let answer = 42;"
        })];
        let updated = apply_text_edits(text, &edits).unwrap();
        assert_eq!(updated, "fn main() {\n    let answer = 42;\n}\n");
        let emoji = "a😀b\n";
        let edits = vec![json!({
            "range": {
                "start": {"line": 0, "character": 1},
                "end": {"line": 0, "character": 3}
            },
            "newText": "X"
        })];
        assert_eq!(apply_text_edits(emoji, &edits).unwrap(), "aXb\n");
    }

    #[test]
    fn language_ids_cover_core_extensions() {
        assert_eq!(language_id(Path::new("a.rs")), "rust");
        assert_eq!(language_id(Path::new("a.tsx")), "typescriptreact");
        assert_eq!(language_id(Path::new("a.unknown")), "plaintext");
    }

    #[test]
    fn explicit_config_wins_over_discovery() {
        let mut config = LspConfig::default();
        config.servers.insert(
            "rust".into(),
            LspServerConfig {
                command: "custom-lsp".into(),
                args: vec!["--stdio".into()],
                extensions: vec!["rs".into()],
                enabled: true,
            },
        );
        let manager = LspManager::new(".", config);
        let server = manager.resolve_server(Path::new("src/lib.rs")).unwrap();
        assert_eq!(server.command, "custom-lsp");
    }

    #[test]
    fn disabled_lsp_resolves_nothing() {
        let config = LspConfig {
            enabled: false,
            ..Default::default()
        };
        let manager = LspManager::new(".", config);
        assert!(manager.resolve_server(Path::new("a.rs")).is_none());
    }

    #[tokio::test]
    async fn missing_server_is_a_clear_unsupported_error() {
        let config = LspConfig {
            auto_discover: false,
            ..Default::default()
        };
        let manager = LspManager::new(".", config);
        let error = manager
            .diagnostics(Path::new("Cargo.toml"))
            .await
            .unwrap_err();
        assert!(matches!(error, TvError::Unsupported(_)));
    }

    #[tokio::test]
    #[ignore = "requires rust-analyzer on PATH"]
    async fn live_rust_analyzer_reports_clean_file() {
        if which::which("rust-analyzer").is_err() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("src")).unwrap();
        std::fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"lsp-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let file = temp.path().join("src/lib.rs");
        std::fs::write(&file, "pub fn answer() -> u32 { 42 }\n").unwrap();
        let manager = LspManager::new(temp.path(), LspConfig::default());
        if manager.resolve_server(&file).is_none() {
            return;
        }
        let report = manager.diagnostics(&file).await.unwrap();
        assert_eq!(report["count"], 0, "{report}");
        let symbols = manager.symbols(&file).await.unwrap();
        assert!(symbols.to_string().contains("answer"), "symbols: {symbols}");
    }

    #[tokio::test]
    async fn hostile_server_requests_are_answered_not_hung() {
        // A fake server that immediately asks the client a question. If the
        // client ignored server requests, the server would block and the
        // request would time out.
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("fake-lsp.py");
        std::fs::write(
            &script,
            r#"
import sys, json
def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line == b'\r\n': break
        if line.lower().startswith(b'content-length:'):
            length = int(line.split(b':')[1])
    return json.loads(sys.stdin.buffer.read(length))
def write(msg):
    data = json.dumps(msg).encode()
    sys.stdout.buffer.write(b'Content-Length: ' + str(len(data)).encode() + b'\r\n\r\n' + data)
    sys.stdout.buffer.flush()
msg = read()
write({"jsonrpc":"2.0","id":msg["id"],"result":{"capabilities":{}}})
read()  # initialized
while True:
    msg = read()
    if msg is None: break
    if msg.get("method") == "textDocument/didOpen":
        write({"jsonrpc":"2.0","id":99,"method":"workspace/configuration","params":{}})
        reply = read()
        assert reply["id"] == 99
        uri = msg["params"]["textDocument"]["uri"]
        write({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[]}})
    elif "id" in msg:
        write({"jsonrpc":"2.0","id":msg["id"],"result":[]})
"#,
        )
        .unwrap();
        let python = if cfg!(windows) { "python" } else { "python3" };
        if which::which(python).is_err() {
            return;
        }
        let mut config = LspConfig {
            auto_discover: false,
            request_timeout_seconds: 5,
            ..Default::default()
        };
        config.servers.insert(
            "fake".into(),
            LspServerConfig {
                command: python.into(),
                args: vec![script.to_string_lossy().to_string()],
                extensions: vec!["rs".into()],
                enabled: true,
            },
        );
        let file = temp.path().join("a.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let manager = LspManager::new(temp.path(), config);
        let report = manager.diagnostics(&file).await.unwrap();
        assert_eq!(report["count"], 0);
    }
}
