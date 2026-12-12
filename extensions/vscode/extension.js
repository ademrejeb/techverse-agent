// Thin client only: all analysis and agent execution lives in the Rust binary.
const vscode = require('vscode');
const cp = require('child_process');

function executable() {
  return vscode.workspace.getConfiguration('tv').get('executable', 'tv');
}

function tricsExecutable() {
  return vscode.workspace.getConfiguration('tv').get('tricsExecutable', 'trics');
}

function workspaceCwd() {
  const folder = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0];
  return folder ? folder.uri.fsPath : undefined;
}

function runJson(args) {
  return new Promise((resolve, reject) => {
    const child = cp.execFile(executable(), args, { cwd: workspaceCwd(), maxBuffer: 8 * 1024 * 1024 }, (error, stdout, stderr) => {
      if (error) {
        reject(new Error(stderr || error.message));
        return;
      }
      try {
        resolve(JSON.parse(stdout));
      } catch (parseError) {
        reject(new Error(`tv returned invalid JSON: ${parseError.message}`));
      }
    });
    child.on('error', reject);
  });
}

function terminalFor(command) {
  const terminal = vscode.window.createTerminal({ name: 'TechVerse Agent', cwd: workspaceCwd() });
  terminal.show(true);
  terminal.sendText(command, true);
}

function quote(value) {
  return '"' + String(value).replace(/"/g, '\\"') + '"';
}

async function runTask(readOnly) {
  const task = await vscode.window.showInputBox({
    prompt: readOnly ? 'Describe the task to plan' : 'Describe the engineering task',
    placeHolder: 'e.g. add focused tests for the parser error path'
  });
  if (!task) return;
  const command = `${executable()} ${readOnly ? 'plan' : 'run'} ${quote(task)}`;
  terminalFor(command);
}

async function showStatus() {
  try {
    const value = await runJson(['--json', 'status']);
    const lines = [
      `profile: ${value.default_profile}`,
      `providers: ${(value.providers || []).join(', ') || 'none'}`,
      `models: ${(value.models || []).length}`,
      `memory records: ${value.memory_records}`,
      `runs: ${(value.runs || []).length}`,
      ...(value.integrations || []).map(item => `${item.name}: ${item.available ? 'ready' : 'unavailable'} — ${item.detail}`)
    ];
    const document = await vscode.workspace.openTextDocument({ content: lines.join('\n'), language: 'text' });
    await vscode.window.showTextDocument(document, { preview: true });
  } catch (error) {
    vscode.window.showErrorMessage(`TV status failed: ${error.message}`);
  }
}

async function doctor() {
  const terminal = vscode.window.createTerminal({ name: 'TV Doctor', cwd: workspaceCwd() });
  terminal.show(true);
  terminal.sendText(`${executable()} doctor`, true);
}

async function showModels() {
  try {
    const models = await runJson(['--json', 'model', 'list']);
    if (!models.length) {
      vscode.window.showWarningMessage('No TV models configured. Run `tv provider add ollama` and `tv model discover`.');
      return;
    }
    const picked = await vscode.window.showQuickPick(models.map(model => ({
      label: `${model.provider}/${model.id}`,
      description: `context ${model.context_window}, tools ${model.tools}`,
      detail: model.notes
    })), { placeHolder: 'Configured TV models' });
    if (picked) vscode.window.showInformationMessage(picked.label);
  } catch (error) {
    vscode.window.showErrorMessage(`TV models failed: ${error.message}`);
  }
}

async function openConfig() {
  try {
    const config = await runJson(['--json', 'config', 'show']);
    const document = await vscode.workspace.openTextDocument({ content: JSON.stringify(config, null, 2), language: 'json' });
    await vscode.window.showTextDocument(document, { preview: true });
  } catch (error) {
    vscode.window.showErrorMessage(`TV config failed: ${error.message}`);
  }
}

function startServer() {
  const terminal = vscode.window.createTerminal({ name: 'TV API', cwd: workspaceCwd() });
  terminal.show(true);
  terminal.sendText(`${executable()} serve --allow-writes`, true);
}


function runTricsJson(args) {
  return new Promise((resolve, reject) => {
    cp.execFile(tricsExecutable(), args, { cwd: workspaceCwd(), maxBuffer: 16 * 1024 * 1024 }, (error, stdout, stderr) => {
      if (error) {
        reject(new Error(stderr || error.message));
        return;
      }
      try {
        resolve(JSON.parse(stdout));
      } catch (parseError) {
        reject(new Error(`TRICS returned invalid JSON: ${parseError.message}`));
      }
    }).on('error', reject);
  });
}

const diagnostics = vscode.languages.createDiagnosticCollection('techverse-trics');

function diagnosticSeverity(value) {
  switch (String(value).toLowerCase()) {
    case 'critical':
    case 'high':
      return vscode.DiagnosticSeverity.Error;
    case 'medium':
      return vscode.DiagnosticSeverity.Warning;
    default:
      return vscode.DiagnosticSeverity.Information;
  }
}

async function refreshDiagnostics() {
  const folder = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0];
  if (!folder) {
    vscode.window.showWarningMessage('Open a folder before refreshing TRICS diagnostics.');
    return;
  }
  try {
    const analysis = await runTricsJson(['--format', 'json', 'editor']);
    const byFile = new Map();
    for (const item of analysis.diagnostics || []) {
      if (item.suppressed || !item.file) continue;
      const uri = vscode.Uri.joinPath(folder.uri, item.file);
      const line = Math.max(0, (item.line || 1) - 1);
      const column = Math.max(0, (item.column || 1) - 1);
      const range = new vscode.Range(line, column, line, column + 1);
      const diagnostic = new vscode.Diagnostic(
        range,
        `${item.rule_id || item.engine}: ${item.message}${item.remediation ? ' Remediation: ' + item.remediation : ''}`,
        diagnosticSeverity(item.severity)
      );
      diagnostic.source = 'TRICS / ' + (item.engine || 'guard');
      diagnostic.code = item.rule_id;
      const key = uri.toString();
      if (!byFile.has(key)) byFile.set(key, []);
      byFile.get(key).push(diagnostic);
    }
    diagnostics.clear();
    for (const [key, items] of byFile) diagnostics.set(vscode.Uri.parse(key), items);
    const count = Array.from(byFile.values()).reduce((sum, items) => sum + items.length, 0);
    vscode.window.showInformationMessage(`TRICS diagnostics refreshed: ${count} finding(s).`);
  } catch (error) {
    vscode.window.showErrorMessage(`TRICS diagnostics failed: ${error.message}`);
  }
}

async function showImpact() {
  const editor = vscode.window.activeTextEditor;
  const folder = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0];
  if (!editor || !folder) {
    vscode.window.showWarningMessage('Open a file in a workspace first.');
    return;
  }
  const relative = vscode.workspace.asRelativePath(editor.document.uri, false);
  try {
    const impact = await runTricsJson(['--format', 'json', 'atlas', 'impact', '--file', relative]);
    const document = await vscode.workspace.openTextDocument({ content: JSON.stringify(impact, null, 2), language: 'json' });
    await vscode.window.showTextDocument(document, { preview: true });
  } catch (error) {
    vscode.window.showErrorMessage(`TRICS impact failed: ${error.message}`);
  }
}

function activate(context) {
  context.subscriptions.push(
    diagnostics,
    vscode.commands.registerCommand('tv.runTask', () => runTask(false)),
    vscode.commands.registerCommand('tv.planTask', () => runTask(true)),
    vscode.commands.registerCommand('tv.showStatus', showStatus),
    vscode.commands.registerCommand('tv.doctor', doctor),
    vscode.commands.registerCommand('tv.showModels', showModels),
    vscode.commands.registerCommand('tv.openConfig', openConfig),
    vscode.commands.registerCommand('tv.refreshDiagnostics', refreshDiagnostics),
    vscode.commands.registerCommand('tv.showImpact', showImpact),
    vscode.commands.registerCommand('tv.startServer', startServer)
  );
}

function deactivate() {}

module.exports = { activate, deactivate };
