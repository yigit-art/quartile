// Reads the error that `quartile check` prints.

/**
 * @param {string} output
 * @param {string} [script] The file that was checked. An error in a file that it imports from
 *   goes on the first line, and says where it is.
 * @returns {{kind: string | undefined, message: string, line: number, column: number, length: number} | null}
 *   Line and column count from 0. An error without a place is put on the line it names.
 */
function parseError(output, script) {
  const text = output.replace(/\r\n/g, "\n");
  const start = /^error(?:\[([a-z-]+)\])?: (.*)$/m.exec(text);
  if (!start) return null;
  const help = /^ *= help: (.*)$/m.exec(text);
  const kind = start[1];
  const message = start[2] + (help ? `\n${help[1]}` : "");
  const place = /^ *--> (.*):(\d+):(\d+)$/m.exec(text);
  const elsewhere = place && script !== undefined && place[1] !== script;
  if (elsewhere) {
    return { kind, message: `${message}\n(in ${place[1]}, line ${place[2]})`, line: 0, column: 0, length: 0 };
  }
  if (!place) {
    const line = / on line (\d+)(?! of |\d)/.exec(start[2]);
    return { kind, message, line: line ? line[1] - 1 : 0, column: 0, length: 0 };
  }
  const marks = /^ *\| *(\^+)$/m.exec(text);
  return { kind, message, line: place[2] - 1, column: place[3] - 1, length: marks ? marks[1].length : 1 };
}

module.exports = { parseError };
