// Colors for scripts and errors, for the playground and the tutorial.

const words = "let|mut|fn|if|else|while|for|in|return|break|continue|true|false|missing|and|or|not|is|import|from|load|sheet|encoding|query|table|test|assert|where|derive|select|drop|rename|units|sort|distinct|take|group|summarize|compute|window|pivot|unpivot|complete|describe|correlate|covariance|regress|compare|bars|boxes|histogram|plot|by|to|join|left_join|on|expect|with|show|save";
const syntax = new RegExp(`(?<c>#.*)|(?<s>\\br"[^"\\n]*"|"(?:\\\\.|[^"\\\\\\n])*"?)|(?<q>\`[^\`\\n]*\`?)|(?<n>@[\\w-]+(?:(?: \\d\\d)?:\\d\\d(?::\\d\\d(?:\\.\\d+)?)?)?|\\b\\d[\\d_]*(?:\\.\\d+)?(?:e[+-]?\\d+)?)|(?<k>\\b(?:${words})\\b|^unit\\b(?= +[a-z_])|\\bas\\b(?= +[\\w(])|\\blatest\\b(?= +[a-z_]))`, "gmu");

function span(kind, text) {
  const out = document.createElement("span");
  out.className = kind;
  out.textContent = text;
  return out;
}

/** @param {string} text @returns {(string | HTMLElement)[]} */
export function colorScript(text) {
  const out = [];
  let end = 0;
  for (const m of text.matchAll(syntax)) {
    const kind = Object.keys(m.groups).find((k) => m.groups[k] !== undefined);
    out.push(text.slice(end, m.index), span(kind, m[0]));
    end = m.index + m[0].length;
  }
  out.push(text.slice(end));
  return out;
}

/** @param {string} text @returns {(string | HTMLElement)[]} */
export function colorErrors(text) {
  return text.split(/(?<=\n)/).map((line) => {
    const kind = /^error(\[[a-z-]+\])?:/.test(line) ? "e" : /^\s*= (help|note):/.test(line) ? "h" : "";
    return kind ? span(kind, line) : line;
  });
}
