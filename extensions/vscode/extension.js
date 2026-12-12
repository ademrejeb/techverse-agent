// Thin client only: all analysis and agent execution lives in the Rust binary.
const vscode = require('vscode');
const cp = require('child_process');

function executable() {
  return vscode.workspace.getConfiguration('tv').get('executable', 'tv');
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

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand('tv.runTask', () => runTask(false)),
    vscode.commands.registerCommand('tv.planTask', () => runTask(true)),
    vscode.commands.registerCommand('tv.showStatus', showStatus),
    vscode.commands.registerCommand('tv.doctor', doctor),
    vscode.commands.registerCommand('tv.showModels', showModels),
    vscode.commands.registerCommand('tv.openConfig', openConfig),
    vscode.commands.registerCommand('tv.startServer', startServer)
  );
}

function deactivate() {}

module.exports = { activate, deactivate };
