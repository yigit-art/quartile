// Turns what `quartile complete` prints into suggestions.

/**
 * @param {string} output
 * @param {string} before the line up to the cursor
 * @param {string} after the rest of the line
 * @returns {{start: number, end: number, items: {name: string, kind: string, insert: string, call: boolean, more: boolean, filter: string, detail: string, about: string}[]}}
 *   Each item replaces the line from `start` to `end`, counted in UTF-16 units.
 */
function suggestions(output, before, after) {
  const { replace, items } = JSON.parse(output);
  const word = replace ? [...before].slice(-replace).join("") : "";
  const quote = /^["`]/.exec(word)?.[0] ?? "";
  // The editor has already written the closing quote.
  const closing = quote && after.startsWith(quote) ? 1 : 0;
  return {
    start: before.length - word.length,
    end: before.length + closing,
    items: items.map((item) => ({
      ...item,
      call: item.insert.endsWith("("),
      // Most steps go on with a column, which can be suggested right away.
      more: item.kind === "step" && item.detail.startsWith(`${item.name} `) && !after.startsWith(" "),
      // Suggestions are compared with what is already there, quote included.
      filter: quote === "`" ? `\`${item.name}` : item.name,
    })),
  };
}

module.exports = { suggestions };
