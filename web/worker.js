// Runs scripts away from the page, so that a long one cannot freeze it.
// Every run gets a fresh instance: an error ends the instance it happens in.
const code = WebAssembly.compileStreaming
  ? WebAssembly.compileStreaming(fetch("quartile.wasm"))
  : fetch("quartile.wasm").then((r) => r.arrayBuffer()).then(WebAssembly.compile);

// The files at the web addresses in a script, if their servers let this page read them.
async function download(script) {
  const addresses = new Set([...script.matchAll(/\bload\s*"(https?:\/\/[^"\\]+)"/gi)].map((m) => m[1]));
  const files = await Promise.all([...addresses].map(async (address) => {
    try {
      const answer = await fetch(address);
      return answer.ok ? [[address, new Uint8Array(await answer.arrayBuffer())]] : [];
    } catch {
      return [];
    }
  }));
  return files.flat();
}

onmessage = async ({ data }) => {
  const { id, script, files, tests, trace, inspect } = data;
  let output = "";
  let ok = false;
  const saved = [];
  try {
    const { exports: q } = await WebAssembly.instantiate(await code, {});
    const give = (content) => {
      const bytes = typeof content === "string" ? new TextEncoder().encode(content) : content;
      const at = q.reserve(bytes.length);
      new Uint8Array(q.memory.buffer, at, bytes.length).set(bytes);
      return [at, bytes.length];
    };
    const text = (at, length) => new TextDecoder().decode(new Uint8Array(q.memory.buffer, at, length));
    const downloaded = script ? await download(script) : [];
    for (const [name, content] of [...files, ...downloaded]) q.add_file(...give(name), ...give(content));
    let crash = "";
    try {
      ok = (inspect ? q.inspect(...give(inspect)) : q.run(...give(script), tests ? 1 : 0, trace ? 1 : 0)) === 0;
    } catch (e) {
      crash = e instanceof RangeError ? "error: the script used too much memory or called functions too deeply\n" : "";
    }
    output = text(q.output(), q.output_len()) + crash;
    if (!ok && !output) output = "error: Quartile itself crashed. Please report this script on GitHub.\n";
    for (let i = 0; i < q.saved_count(); i++) {
      const whole = text(q.saved(i), q.saved_len(i));
      const end = whole.indexOf("\n");
      saved.push([whole.slice(0, end), whole.slice(end + 1)]);
    }
  } catch (e) {
    output = `error: Quartile could not start in this browser (${e.message})\n`;
  }
  postMessage({ id, ok, output, saved });
};
