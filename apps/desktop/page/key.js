// Finds the key in what somebody has pasted: a line from a chat, a whole command, a quoted mail.
// The service only takes the key itself, so what people and their programs add goes away here.
// The form of a key is in contracts/device-sync/README.md.

/// More than anybody pastes to join a space.
const LONGEST = 5000;
const INVISIBLE = /[\u00ad\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g;
/// `> ` before each line of a mail that somebody answers.
const QUOTED = /^\s*(?:>\s*)+/gm;
/// `mesh.example.org:8443/`, the part of a key before its letters.
const PLACE = /(?:\b[a-z0-9](?:[a-z0-9_.-]*[a-z0-9])?|\[[0-9a-f:.]+\])(?::\d{1,5})?\//gi;
/// From before there were keys, and with every way to recognise the server.
const JOIN_LINE =
  /https?:\/\/(?:[a-z0-9_.-]+|\[[0-9a-f:.]+\]):\d{1,5}#[0-9a-f]{64}(?:,public-ca|(?:,sha256:[0-9a-f]{64})+)?/gi;
const LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Each key once. One that has lost its end is among them: the service says what is wrong.
export function findKeys(pasted) {
  const text = pasted.slice(0, LONGEST).replace(INVISIBLE, "").replace(QUOTED, "");
  // Long enough that mail programs break it, and with a beginning that nothing else has.
  const found = new Set(text.replace(/\s+/g, "").match(JOIN_LINE));
  for (const { 0: place, index } of text.matchAll(PLACE)) {
    const letters = lettersOf(text.slice(index + place.length));
    if (letters) found.add(place + letters);
  }
  return [...found];
}

/// How long the letters of a whole key are. The first byte says it: 1, or 16 and the number of
/// fingerprints. `NaN` if these are not the letters of a key.
function wholeLength(letters) {
  const [first, second] = [letters[0], letters[1]].map((letter) => LETTERS.indexOf(letter));
  const kind = first >= 0 && second >= 0 ? (first << 2) | (second >> 4) : NaN;
  const pins = kind === 1 ? 0 : kind > 16 && kind <= 20 ? kind - 16 : NaN;
  return Math.ceil(((1 + 32 + 16 + 32 * pins + 4) * 8) / 6);
}

function lettersOf(rest) {
  const [word] = rest.trimStart().match(/^[\w-]*/);
  const length = wholeLength(word);
  if (Number.isNaN(length)) return null;
  if (word.length >= length) return word;
  // Broken into several lines. Exactly the right number of letters, and then something else.
  const broken = new RegExp(`^(?:\\s*[\\w-]){${length}}(?![\\w-])`).exec(rest);
  return broken ? broken[0].replace(/\s+/g, "") : word;
}
