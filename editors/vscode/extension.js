const { execFile } = require("node:child_process");
const path = require("node:path");
const vscode = require("vscode");
const { suggestions } = require("./complete.js");
const { parseError } = require("./errors.js");
const { nameAt, renamed, isSafe } = require("./names.js");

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

/** What `quartile` answers to a script, or nothing if it cannot tell. */
function ask(command, uri, text, cancel) {
  if (uri.scheme !== "file" || !vscode.workspace.isTrusted) return Promise.resolve(undefined);
  return new Promise((resolve) => {
    const options = { cwd: path.dirname(uri.fsPath), maxBuffer: 16 * 1024 * 1024 };
    const job = execFile(program(uri), [command, uri.fsPath], options, (error, stdout) => {
      resolve(error || cancel?.isCancellationRequested ? undefined : stdout);
    });
    cancel?.onCancellationRequested(() => job.kill());
    job.stdin.on("error", () => {});
    job.stdin.end(text);
  });
}

/** Says what a name is. A column has the type and the values that the data gives it at that step. */
async function hover(document, position, cancel) {
  const range = document.getWordRangeAtPosition(position, /`[^`\n]+`|[\p{L}_][\p{L}\p{N}_]*/u);
  if (!range) return;
  const before = document.getText(new vscode.Range(new vscode.Position(0, 0), range.start));
  const answer = await ask("complete", document.uri, before, cancel);
  const name = document.getText(range).replace(/`/g, "");
  const item = answer && JSON.parse(answer).items.find((i) => i.name === name);
  if (!item) return;
  const text = new vscode.MarkdownString().appendCodeblock(`${item.name}: ${item.detail}`.replace(/: $/, ""), "quartile");
  return new vscode.Hover(text.appendText(item.about), range);
}

async function find(document, position, cancel) {
  const answer = await ask("names", document.uri, document.getText(), cancel);
  return { answer, name: answer && nameAt(answer, document.offsetAt(position)) };
}

const place = (document, [start, end]) => new vscode.Range(document.positionAt(start), document.positionAt(end));

async function definition(document, position, cancel) {
  const { name } = await find(document, position, cancel);
  if (!name) return;
  if (name.kind !== "import") return new vscode.Location(document.uri, place(document, name.places[0]));
  const file = vscode.Uri.file(path.resolve(path.dirname(document.uri.fsPath), name.file));
  const other = await vscode.workspace.openTextDocument(file);
  const answer = await ask("names", file, other.getText(), cancel);
  const made = answer && JSON.parse(answer).find((n) => n.kind !== "variable" && n.name === name.name);
  return new vscode.Location(file, made ? place(other, made.places[0]) : new vscode.Position(0, 0));
}

async function references(document, position, { includeDeclaration }, cancel) {
  const { name } = await find(document, position, cancel);
  return name?.places.slice(includeDeclaration ? 0 : 1).map((p) => new vscode.Location(document.uri, place(document, p)));
}

/** Columns get their names from the data, so only variables and functions can have another one. */
async function renameRange(document, position, cancel) {
  const { answer, name } = await find(document, position, cancel);
  if (!answer) throw new Error("Correct the mistakes in the script first.");
  if (!name) throw new Error("Only variables and functions can be renamed. For a column, use the step `rename`.");
  if (name.kind === "import") throw new Error(`This function is from ${name.file}. Rename it there.`);
  const offset = document.offsetAt(position);
  return place(document, name.places.find(([start, end]) => start <= offset && offset <= end));
}

async function rename(document, position, to, cancel) {
  const { answer, name } = await find(document, position, cancel);
  if (!name || name.kind === "import") return;
  const after = await ask("names", document.uri, renamed(document.getText(), name, to), cancel);
  if (!after || !isSafe(answer, after, name, to)) throw new Error(`${to} cannot be used here: it is not a name, or something else has it.`);
  const edit = new vscode.WorkspaceEdit();
  for (const p of name.places) edit.replace(document.uri, place(document, p), to);
  return edit;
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
    vscode.languages.registerHoverProvider("quartile", { provideHover: hover }),
    vscode.languages.registerDefinitionProvider("quartile", { provideDefinition: definition }),
    vscode.languages.registerReferenceProvider("quartile", { provideReferences: references }),
    vscode.languages.registerRenameProvider("quartile", { prepareRename: renameRange, provideRenameEdits: rename }),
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
