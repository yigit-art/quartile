const { execFile } = require("node:child_process");
const path = require("node:path");
const vscode = require("vscode");
const { suggestions } = require("./complete.js");
const { parseError } = require("./errors.js");

const INSTALL = "https://github.com/yigit-art/quartile#try-it";
const ERRORS = "https://github.com/yigit-art/quartile/blob/main/docs/errors.md";
let problems;
let warned = false;
const checks = new Map();

function program(uri) {
  return vscode.workspace.getConfiguration("quartile", uri).get("path") || "quartile";
}

async function notFound() {
  if (warned) return;
  warned = true;
  const choice = await vscode.window.showWarningMessage(
    "The quartile program was not found. Install it, or set its place in quartile.path.",
    "How to install",
  );
  if (choice) vscode.env.openExternal(vscode.Uri.parse(INSTALL));
}

function check(document) {
  const { uri } = document;
  const wanted = vscode.workspace.getConfiguration("quartile", uri).get("checkOnSave");
  if (document.languageId !== "quartile" || uri.scheme !== "file" || !wanted || !vscode.workspace.isTrusted) return;
  // A newer check makes an older one pointless.
  checks.get(uri.fsPath)?.kill();
  const cwd = path.dirname(uri.fsPath);
  const job = execFile(program(uri), ["check", uri.fsPath], { cwd }, (error, _, stderr) => {
    if (checks.get(uri.fsPath) !== job) return;
    checks.delete(uri.fsPath);
    if (error?.code === "ENOENT") return void notFound();
    const found = error && parseError(stderr, uri.fsPath);
    if (!found) return void problems.delete(uri);
    // Columns count characters, but VS Code counts UTF-16 units.
    const text = found.line < document.lineCount ? document.lineAt(found.line).text : "";
    const units = (n) => [...text].slice(0, n).join("").length;
    const range = found.length
      ? new vscode.Range(found.line, units(found.column), found.line, units(found.column + found.length))
      : new vscode.Range(found.line, 0, found.line, text.length);
    const problem = new vscode.Diagnostic(range, found.message);
    problem.source = "quartile";
    if (found.kind) problem.code = { value: found.kind, target: vscode.Uri.parse(`${ERRORS}#${found.kind}`) };
    problems.set(uri, [problem]);
  });
  checks.set(uri.fsPath, job);
}

/** Asks `quartile` what can be written at a place, with the columns that the data has there. */
function suggest(document, position, cancel) {
  const { uri } = document;
  const wanted = vscode.workspace.getConfiguration("quartile", uri).get("suggest");
  if (uri.scheme !== "file" || !wanted || !vscode.workspace.isTrusted) return;
  return new Promise((resolve) => {
    const options = { cwd: path.dirname(uri.fsPath), maxBuffer: 16 * 1024 * 1024 };
    const job = execFile(program(uri), ["complete", uri.fsPath], options, (error, stdout) => {
      // Without `quartile`, or with one that is too old, there is nothing to suggest.
      if (error || cancel.isCancellationRequested) return resolve(undefined);
      const line = document.lineAt(position.line).text;
      const { start, end, items } = suggestions(stdout, line.slice(0, position.character), line.slice(position.character));
      const range = new vscode.Range(position.line, start, position.line, end);
      resolve(items.map((item, i) => {
        const out = new vscode.CompletionItem({ label: item.name, description: item.detail }, KINDS[item.kind]());
        out.documentation = item.about;
        out.insertText = item.call ? new vscode.SnippetString(`${item.insert}$0)`) : item.insert;
        if (item.more) {
          out.insertText = `${item.insert} `;
          out.command = { command: "editor.action.triggerSuggest", title: "Suggest columns" };
        }
        out.filterText = item.filter;
        // Columns come before functions, in the order of the table.
        out.sortText = String(i).padStart(6, "0");
        out.range = range;
        return out;
      }));
    });
    cancel.onCancellationRequested(() => job.kill());
    job.stdin.on("error", () => {});
    job.stdin.end(document.getText(new vscode.Range(new vscode.Position(0, 0), position)));
  });
}

/** The whole script with the usual spaces, from `quartile fmt`. */
function format(document, _, cancel) {
  const { uri } = document;
  if (!vscode.workspace.isTrusted) return;
  return new Promise((resolve) => {
    const options = { maxBuffer: 16 * 1024 * 1024 };
    const job = execFile(program(uri), ["fmt", "-"], options, (error, stdout) => {
      if (error?.code === "ENOENT") notFound();
      // A script with a mistake stays as it is; the mistake is underlined on saving.
      if (error || cancel.isCancellationRequested) return resolve(undefined);
      const all = new vscode.Range(new vscode.Position(0, 0), document.lineAt(document.lineCount - 1).range.end);
      resolve([vscode.TextEdit.replace(all, stdout)]);
    });
    cancel.onCancellationRequested(() => job.kill());
    job.stdin.on("error", () => {});
    job.stdin.end(document.getText());
  });
}

const KINDS = {
  column: () => vscode.CompletionItemKind.Field,
  variable: () => vscode.CompletionItemKind.Variable,
  table: () => vscode.CompletionItemKind.Struct,
  function: () => vscode.CompletionItemKind.Function,
  step: () => vscode.CompletionItemKind.Keyword,
  value: () => vscode.CompletionItemKind.Value,
  file: () => vscode.CompletionItemKind.File,
};

/** Runs `quartile` as a task, which shows its output in a terminal. */
async function run(command, uri) {
  uri ??= vscode.window.activeTextEditor?.document.uri;
  if (uri?.scheme !== "file") return;
  if (!vscode.workspace.isTrusted) {
    return void vscode.window.showWarningMessage("Quartile runs scripts only in a trusted folder.");
  }
  const open = vscode.workspace.textDocuments.find((d) => d.uri.toString() === uri.toString());
  if (open?.isDirty && !(await open.save())) return;
  const task = new vscode.Task(
    { type: "quartile", command },
    vscode.workspace.getWorkspaceFolder(uri) ?? vscode.TaskScope.Workspace,
    `${command} ${path.basename(uri.fsPath)}`,
    "quartile",
    new vscode.ProcessExecution(program(uri), [command, uri.fsPath], { cwd: path.dirname(uri.fsPath) }),
  );
  task.presentationOptions = { clear: true, showReuseMessage: false, panel: vscode.TaskPanelKind.Dedicated };
  await vscode.tasks.executeTask(task);
}

function activate(context) {
  problems = vscode.languages.createDiagnosticCollection("quartile");
  context.subscriptions.push(
    problems,
    vscode.languages.registerCompletionItemProvider("quartile", { provideCompletionItems: suggest }, " ", "(", '"', "`"),
    vscode.languages.registerDocumentFormattingEditProvider("quartile", { provideDocumentFormattingEdits: format }),
    vscode.workspace.onDidOpenTextDocument(check),
    vscode.workspace.onDidSaveTextDocument(check),
    vscode.workspace.onDidCloseTextDocument((d) => problems.delete(d.uri)),
    ...["run", "test", "inspect"].map((command) =>
      vscode.commands.registerCommand(`quartile.${command}`, (uri) => run(command, uri))),
  );
  vscode.workspace.textDocuments.forEach(check);
}

module.exports = { activate };
