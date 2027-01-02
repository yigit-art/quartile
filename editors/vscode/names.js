// What `quartile names` says about a script.

/** The name that stands at a place, which counts UTF-16 units from the start of the script. */
function nameAt(json, offset) {
  return JSON.parse(json).find((n) => n.places.some(([start, end]) => start <= offset && offset <= end));
}

/** The script with another name at all places of `name`. */
function renamed(script, name, to) {
  return [...name.places].reverse().reduce((text, [start, end]) => text.slice(0, start) + to + text.slice(end), script);
}

/**
 * Whether the names of the new script are those of the old one, but for the one that changed. They are not
 * if the new name belongs to something else, or hides it.
 */
function isSafe(before, after, name, to) {
  const shape = (json) => JSON.parse(json).map((n) => `${n.kind} ${n.places.length}`).join();
  const plain = to.replace(/^`|`$/g, "");
  const changed = JSON.parse(after)[JSON.parse(before).findIndex((n) => n.places[0][0] === name.places[0][0])];
  return shape(before) === shape(after) && changed?.name === plain;
}

module.exports = { nameAt, renamed, isSafe };
