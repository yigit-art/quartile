# Quartile for VS Code

For scripts in [Quartile](https://github.com/yigit-art/quartile), a compiled language for data that checks your
script against your real data before running it.

- Colors for `.qtl` files.
- Errors are underlined when you open or save a script, with the help that comes with them. Quartile checks the
  script against its data, so this also finds misspelled columns and missing values.
- Suggestions while you write: steps, functions, and the columns that your file has at that step, with their types.
  After `city == "`, it suggests the cities in the file, and after `load "`, the data files in the folder.
- Point at a name to see what it is: a column with its type and some of its values, a function with an example.
- **Go to Definition**, **Find All References** and **Rename Symbol** for variables and functions. Columns get their names from
  the data, so they are not renamed.
- **Format Document** gives a script the usual spaces and indents. Switch on `editor.formatOnSave` to do it on each save.
- A run button, and **Quartile: Run Tests** in the command palette.
- Right-click a CSV file and choose **Quartile: Inspect Data** to see what looks wrong in it.

To install the extension, download `quartile-vscode.vsix` from the
[latest release](https://github.com/yigit-art/quartile/releases/latest), and choose **Install from VSIX...** in the menu of
the Extensions view.

[Install Quartile](https://github.com/yigit-art/quartile#try-it), too. If it is not on your PATH, set `quartile.path`.
