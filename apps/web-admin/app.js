// The admin's page. It keeps no state of its own: it asks the server every few seconds and
// draws what has changed. The interface is contracts/admin-api/README.md. What people read as
// "space" is a "network" there.
//
// Everything that comes from the server goes into the page as text, never as HTML.
import { changeLanguage, refusal, say } from "./words.js";

const ASK_EVERY = 3000;
// A managed agent asks every 5 seconds, others can take 25.
const ONLINE_SECONDS = 30;
// After a part of the page was drawn again, for the second half of a double click.
const SETTLE = 1000;
// How long to wait, in seconds, each time a proxy says that we ask too often.
const WAITS = [1, 2, 4, 8, 10, 10];

const main = document.getElementById("main");
const trouble = document.getElementById("trouble");
const message = document.getElementById("message");
const leaveButton = document.getElementById("leave");

// Who is signed in: the name of an account, or null for whoever has the admin token, and a key made
// from the password or the token, which are forgotten after that. See also `kept`.
let me = null;
// What the sign-in form asks for.
let wantsToken = false;
// Whether the browser shall keep the key, for somebody who has just signed in, or `null`. It
// counts once the server has shown that this is the right one.
let toKeep = null;
// Whether it does already.
let isKept = false;
// What the server's clock shows more than ours, in milliseconds.
let clockDifference = 0;
let refresh = async () => {};
// Draws the page again, for example in another language.
let redraw = () => {};
// Counts the refreshes, so that a slow one does not overwrite a later one.
let latest = 0;

// ---------------------------------------------------------------- asking the server

/// The server says no, in its own words.
class Refused extends Error {}
/// Nobody answered, or somebody who does not know the token: a proxy while the server starts
/// anew, or a program that has its address.
class NoAnswer extends Error {}
/// Too many requests, or too many wrong passwords for this name, from wherever.
class Busy extends NoAnswer {}
/// The server knows another token or password than the one that was typed here, or no such account,
/// or this is not the server.
class WrongKey extends Error {}
/// Somebody signed out, or in again, while this was on its way.
class Outdated extends Error {}

const sleep = (seconds) => new Promise((wake) => setTimeout(wake, seconds * 1000));
const bytes = (text) => new TextEncoder().encode(text);
const hex = (data) =>
  Array.from(new Uint8Array(data), (byte) => byte.toString(16).padStart(2, "0")).join("");
const fromHex = (text) => Uint8Array.from(text.match(/../g) ?? [], (pair) => parseInt(pair, 16));
const sha256 = (data) => crypto.subtle.digest("SHA-256", data);

/// Not even this page can get it out again, only use it.
const signingKey = (data) =>
  crypto.subtle.importKey("raw", data, { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
const withToken = async (token) => ({ name: null, key: await signingKey(await sha256(bytes(token))) });

/// What an account signs with. Slow on purpose, because people invent passwords: whoever has seen a
/// signed request can try others. The same password gives another key on each server.
async function passwordKey(name, password) {
  const answer = await fetch("/v1/admin/salt", { cache: "no-store", redirect: "error" }).catch(() => null);
  if (!answer?.ok) throw new NoAnswer();
  const { salt } = await answer.json().catch(() => { throw new NoAnswer(); });
  const typed = bytes(password.normalize("NFKC"));
  const material = await crypto.subtle.importKey("raw", typed, "PBKDF2", false, ["deriveBits"]);
  const about = bytes(["MeshNet account v1", salt, name].join("\n"));
  const how = { name: "PBKDF2", hash: "SHA-256", salt: about, iterations: 600_000 };
  return new Uint8Array(await crypto.subtle.deriveBits(how, material, 256));
}

/// Whoever is patient waits when a proxy says that we ask too often, and asks again.
async function ask(method, page, body, isPatient = true) {
  const used = me;
  try {
    return await askAs(used, method, page, body, isPatient ? WAITS : []);
  } finally {
    // In place of whatever came out of it.
    if (used !== me) throw new Outdated();
  }
}

/// How the request says whose key it is signed with.
const scheme = ({ name, invitation }) =>
  invitation ? `MeshNetInvitation ${invitation}.` : name ? `MeshNetAccount ${name}.` : "MeshNetPage ";

/// Somebody can be in between: a proxy, or another program that has this address, now or in a
/// moment. So neither token nor password is ever sent. The request has a code that only somebody
/// with the key can calculate, and so must the answer. `content` can be a function of the nonce, for
/// what is covered with it.
async function askAs(who, method, page, content, waits = WAITS) {
  const { key } = who;
  const target = `/v1/admin/${page}`;
  let [attempts, waited] = [0, 0];
  while (attempts < 3) {
    const time = Date.now() + clockDifference;
    const nonce = hex(crypto.getRandomValues(new Uint8Array(16)));
    const toSay = typeof content === "function" ? await content(nonce) : content;
    const body = toSay ? JSON.stringify(toSay) : "";
    const request = ["MeshNet admin request v1", time, nonce, method, target,
      hex(await sha256(bytes(body)))].join("\n");
    const code = hex(await crypto.subtle.sign("HMAC", key, bytes(request)));
    let answer, data;
    try {
      answer = await fetch(target, {
        method,
        headers: { authorization: `${scheme(who)}${time}.${nonce}.${code}` },
        body: body || undefined,
        cache: "no-store",
        redirect: "error",
      });
      data = await answer.arrayBuffer();
    } catch {
      throw new NoAnswer();
    }
    const said = ["MeshNet admin answer v1", nonce, answer.status, hex(await sha256(data))].join("\n");
    const proof = fromHex(answer.headers.get("meshnet-proof") ?? "");
    if (!(await crypto.subtle.verify("HMAC", key, proof, bytes(said)))) {
      if (answer.status === 401) throw new WrongKey();
      if (answer.status !== 429) throw new NoAnswer();
      if (waited === waits.length) throw new Busy();
      // The server has not seen this request, so nothing is done twice.
      await sleep(waits[waited]);
      waited += 1;
      continue;
    }
    if (answer.status === 204) return null;
    const document = JSON.parse(new TextDecoder().decode(data));
    if (answer.ok) return document.hidden === undefined ? document : uncover(key, nonce, document);
    if (document.server_time === undefined) {
      throw Object.assign(new Refused(refusal(document.error, document.message)), { word: document.error });
    }
    // Our clock is wrong, or the server has just started. Sign again with its time.
    clockDifference = document.server_time - Date.now();
    attempts += 1;
  }
  throw new NoAnswer();
}

/// Secrets travel covered, because a proxy may read along: each byte is combined with one of a
/// stream that only somebody with the key can make. Doing it twice uncovers them.
async function cover(key, place, nonce, data) {
  const covered = new Uint8Array(data);
  for (let block = 0; block * 32 < covered.length; block += 1) {
    const about = bytes([`MeshNet hidden ${place} v1`, nonce, block].join("\n"));
    const stream = new Uint8Array(await crypto.subtle.sign("HMAC", key, about));
    stream.forEach((byte, at) => (covered[block * 32 + at] ^= byte));
  }
  return covered;
}
/// The key of a space, or an invitation.
const uncover = async (key, nonce, { hidden, ...rest }) => ({
  ...rest,
  secret: new TextDecoder().decode(await cover(key, "answer", nonce, fromHex(hidden))),
});

/// Gives the server a key made from a new password. `who` may do that. If an answer gets lost, now
/// or the time before, the new key shows whether it was done. Not without a reason: each try with a
/// wrong key counts.
async function sendKey(who, page, name, password, wasLost = false) {
  const fresh = await passwordKey(name, password);
  const next = { name, key: await signingKey(fresh) };
  const body = async (nonce) => ({
    ...(who.invitation ? { name } : {}),
    hidden_key: hex(await cover(who.key, "request", nonce, fresh)),
  });
  try {
    await askAs(who, "POST", page, body);
  } catch (error) {
    const isUnclear = error instanceof NoAnswer || (error instanceof WrongKey && wasLost);
    if (!isUnclear) throw error;
    await askAs(next, "GET", "networks", undefined, []).catch(() => { throw error; });
  }
  return next;
}

// ---------------------------------------------------------------- staying signed in

/// Whether this name means the computer itself, whichever that is.
function isLocal(host) {
  return /^(localhost|.+\.localhost|127\..+|\[::1\])$/.test(host);
}

/// The browser's own store. It keeps the key as one that no script can read out, only use, also
/// not one that somebody else puts at this address one day. Without TLS, the next program with
/// this port could use it, so there it is not even offered.
const kept = {
  isPossible: isSecureContext && !isLocal(location.hostname),

  async use(mode, work) {
    const opening = indexedDB.open("meshnet", 1);
    opening.onupgradeneeded = () => opening.result.createObjectStore("keys");
    const done = (request) =>
      new Promise((resolve, reject) => {
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
      });
    const database = await done(opening);
    try {
      return await done(work(database.transaction("keys", mode).objectStore("keys")));
    } finally {
      database.close();
    }
  },
  /// From before there were accounts, it can be the key alone.
  async load() {
    const found = kept.isPossible ? await kept.use("readonly", (keys) => keys.get("admin")) : null;
    return found instanceof CryptoKey ? { name: null, key: found } : found;
  },
  save: (who) => kept.use("readwrite", (keys) => keys.put(who, "admin")),
  /// Only for whoever signs out. That the server does not answer, or does not know the key, may
  /// pass.
  forget: async () => kept.isPossible && kept.use("readwrite", (keys) => keys.delete("admin")),
};
// Whoever signs out means all tabs.
const tabs = new BroadcastChannel("meshnet");
tabs.onmessage = () => {
  isKept = false;
  // Somebody who is about to register here is not signed in, and would lose what they have typed.
  if (me) signIn();
};

async function signOut() {
  isKept = false;
  signIn();
  tabs.postMessage("signed out");
  try {
    await kept.forget();
  } catch {
    message.textContent = say("not_forgotten");
    message.hidden = false;
  }
}

// ---------------------------------------------------------------- buttons

/// Runs what a button does. The button waits for it, and a refusal is shown.
async function act(button, work) {
  button.disabled = true;
  message.hidden = true;
  try {
    await work();
  } catch (error) {
    if (error instanceof Outdated) return;
    if (error instanceof WrongKey) return signIn(wrongKey());
    message.textContent = error instanceof Refused ? error.message : say("unclear");
    message.hidden = false;
  }
  await refresh();
  button.disabled = false;
}

// Things move when a part is drawn again, for example when the first of several devices is
// approved. A click that was meant for what was there before must not press the next button.
// They look pale for that time, or somebody would wonder why nothing happens.
let settling;
function settle() {
  main.classList.add("settling");
  clearTimeout(settling);
  settling = setTimeout(() => main.classList.remove("settling"), SETTLE);
}
main.addEventListener(
  "click",
  (event) => {
    if (event.target.closest("button") && main.classList.contains("settling")) {
      event.preventDefault();
      event.stopPropagation();
    }
  },
  true,
);

// ---------------------------------------------------------------- making elements

function h(tag, properties = {}, ...children) {
  const element = Object.assign(document.createElement(tag), properties);
  element.append(...children.flat(Infinity).filter((child) => child != null));
  return element;
}

const button = (text, work, className = "") => {
  const element = h("button", { type: "button", className }, text);
  element.onclick = () => act(element, work);
  return element;
};

const field = (label, input, help) =>
  h("label", {}, h("span", {}, label), input, help && h("small", {}, help));

const form = (work, ...children) => {
  const element = h("form", {}, ...children);
  element.onsubmit = (event) => {
    event.preventDefault();
    act(element.querySelector("button[type=submit]"), work);
  };
  return element;
};

/// For a name. The browser would only say that it does not match the format, and in its own
/// words. This says beside the field what is allowed, as soon as something else is there.
function nameField(input, label = say("name"), hint = say("name_help")) {
  Object.assign(input, {
    required: true, maxLength: 63, pattern: "[a-z0-9]([a-z0-9\\-]*[a-z0-9])?", autocapitalize: "off",
  });
  const help = h("small", {}, hint ?? "");
  const explain = () => {
    const isWrong = input.value !== "" && !input.validity.valid;
    help.textContent = isWrong ? say("name_wrong", input.value) : (hint ?? "");
    help.className = isWrong ? "bad" : "";
  };
  input.oninput = explain;
  input.oninvalid = (event) => {
    event.preventDefault();
    explain();
    help.className = "bad";
    input.focus();
  };
  return h("label", {}, h("span", {}, label), input, help);
}

/// On a phone each row becomes a block, so each cell knows what it is about.
const table = (heads, rows) => {
  const cell = (content, place) => {
    const element = h("td", {}, h("div", {}, content));
    element.dataset.head = heads[place];
    return element;
  };
  return h(
    "table",
    {},
    h("thead", {}, h("tr", {}, heads.map((head) => h("th", {}, head)))),
    h("tbody", {}, rows.map((cells) => h("tr", {}, cells.map(cell)))),
  );
};

let choices = 0;
/// One of a few, each with a sentence about what it means. The second part says which.
function choice(title, options, chosen) {
  const name = `choice-${(choices += 1)}`;
  const inputs = options.map(({ value }) =>
    h("input", { type: "radio", name, value, checked: value === chosen }),
  );
  const labels = options.map(({ text, help }, place) =>
    h("label", { className: "choice" }, inputs[place], h("span", {}, text, h("small", {}, help))),
  );
  const element = h("fieldset", {}, h("legend", {}, title), labels);
  return [element, () => inputs.find((input) => input.checked).value];
}

/// Asks before something that cannot be taken back. Gives `null`, or whether the box was ticked.
function askFirst(text, action, option) {
  const box = h("input", { type: "checkbox" });
  const answer = (word, value, className) => {
    const element = h("button", { type: "button", className }, word);
    element.onclick = () => dialog.close(value);
    return element;
  };
  const dialog = h(
    "dialog",
    {},
    h("p", {}, text),
    option ? h("label", { className: "check" }, box, h("span", {}, option)) : null,
    h("div", { className: "buttons" }, answer(say("cancel"), "", "quiet"), answer(action, "yes", "")),
  );
  main.append(dialog);
  dialog.showModal();
  // The second half of a double click must not answer.
  settle();
  return new Promise((resolve) => {
    dialog.onclose = () => {
      dialog.remove();
      resolve(dialog.returnValue === "yes" ? { ticked: box.checked } : null);
    };
  });
}

/// A part of the page that is drawn again only if its data is not the same as before, so
/// that a button does not vanish under the mouse.
function part(draw) {
  const element = h("div");
  let drawn;
  return [
    element,
    (data) => {
      const text = JSON.stringify(data);
      if (text === drawn) return;
      if (drawn !== undefined) settle();
      element.replaceChildren(...[draw(data)].flat(Infinity));
      drawn = text;
    },
  ];
}

function copyable(text) {
  const code = h("code", {}, text);
  const copy = h("button", { type: "button", className: "quiet" }, say("copy"));
  copy.onclick = async () => {
    try {
      await navigator.clipboard.writeText(text);
      copy.textContent = say("copied");
      setTimeout(() => (copy.textContent = say("copy")), 1500);
    } catch {
      getSelection().selectAllChildren(code);
    }
  };
  return h("div", { className: "copyable" }, code, copy);
}

// ---------------------------------------------------------------- signing in

/// What to say when the server does not know the key of whoever is signed in.
const wrongKey = () => say(me?.name ? "account_wrong" : "token_wrong");

/// Nobody is signed in from now on.
function signedOut() {
  if (me) wantsToken = me.name === null;
  me = null;
  refresh = async () => {};
  leaveButton.hidden = true;
  message.hidden = true;
  trouble.textContent = "";
  toKeep = null;
}

/// Whether to stay signed in, and what was chosen.
function staying() {
  const box = h("input", { type: "checkbox", checked: isKept });
  const element = kept.isPossible
    ? h("label", { className: "check" }, box,
        h("span", {}, say("stay"), h("small", {}, say("stay_help"))))
    : null;
  return [element, () => box.checked];
}

/// A form for whoever is not signed in yet. `work` gives who it is then, or throws.
function entrance(label, work, describe, ...children) {
  const [stay, isStaying] = staying();
  const problem = h("p", { className: "bad", role: "alert", hidden: true });
  const show = (text) => {
    problem.textContent = text ?? "";
    problem.hidden = !text;
  };
  const submit = h("button", { type: "submit" }, label);
  const box = h("form", { className: "card narrow" }, children, problem, stay, submit);
  box.onsubmit = async (event) => {
    event.preventDefault();
    submit.disabled = true;
    try {
      const who = await work();
      // Meanwhile somebody may have opened something else.
      if (!box.isConnected) return;
      me = who;
      toKeep = isStaying();
      start();
    } catch (error) {
      show(describe(error));
    }
    submit.disabled = false;
  };
  return [box, show];
}
const anyProblem = (error) =>
  error instanceof Refused ? error.message
  : error instanceof WrongKey ? say("account_wrong")
  : say(error instanceof Busy ? "busy" : "offline");

function signIn(problem) {
  signedOut();
  redraw = signIn;
  const name = h("input", { required: true, autocomplete: "username", autocapitalize: "off", spellcheck: false });
  const input = h("input", {
    type: "password", required: true, autocomplete: wantsToken ? "off" : "current-password",
  });
  const work = async () => {
    // Without the spaces that are often copied with it.
    if (wantsToken) return withToken(input.value.trim());
    const who = name.value.trim().toLowerCase();
    // Nobody can be called anything else, and a browser would not even send it.
    if (!/^[a-z0-9-]+$/.test(who)) throw new WrongKey();
    return { name: who, key: await signingKey(await passwordKey(who, input.value)) };
  };
  const other = h("button", { type: "button", className: "quiet" }, say(wantsToken ? "use_account" : "use_token"));
  other.onclick = () => {
    wantsToken = !wantsToken;
    signIn();
  };
  const [box, show] = entrance(
    say("sign_in"),
    work,
    anyProblem,
    h("h1", {}, say(wantsToken ? "token_title" : "sign_in")),
    wantsToken ? null : field(say("account_name"), name),
    field(say(wantsToken ? "token_title" : "password"), input, say(wantsToken ? "token_help" : "account_help")),
  );
  show(problem);
  box.append(h("p", {}, other));
  main.replaceChildren(box);
  (wantsToken ? input : name).focus();
}

const SHORTEST_PASSWORD = 12;
/// 32 letters and digits that nobody confuses, so each is worth 5 bits.
const LETTERS = "abcdefghijkmnpqrstuvwxyz23456789";
function strongPassword() {
  const letters = Array.from(crypto.getRandomValues(new Uint8Array(20)), (byte) => LETTERS[byte % 32]);
  return letters.join("").replace(/.{5}(?=.)/g, "$&-");
}

/// A new password, twice. The server never sees it, so only this page can ask for a good one.
function newPassword() {
  const make = () =>
    h("input", { type: "password", required: true, minLength: SHORTEST_PASSWORD, autocomplete: "new-password" });
  const [first, second] = [make(), make()];
  const compare = () =>
    second.setCustomValidity(first.value === second.value ? "" : say("password_differs"));
  first.oninput = second.oninput = compare;
  const suggest = h("button", { type: "button", className: "quiet" }, say("suggest"));
  suggest.onclick = () => {
    const password = strongPassword();
    for (const input of [first, second]) Object.assign(input, { type: "text", value: password });
    compare();
  };
  const elements = [
    field(say("new_password"), first, say("password_help", SHORTEST_PASSWORD)),
    field(say("password_again"), second),
    h("p", {}, suggest),
  ];
  return [elements, () => first.value];
}

// ---------------------------------------------------------------- invitations

const INVITED = "#invite=";

/// Somebody opens the link that an admin has sent. It is taken out of the address, where others could
/// see it and a bookmark would keep it. The browser's history has it all the same, until it is used.
function openInvitation() {
  const text = location.hash.slice(INVITED.length);
  history.replaceState(null, "", location.pathname);
  const [, invitation, digits] = text.match(/^meshnet-invitation-(\d+)-([0-9a-f]{64})$/) ?? [];
  if (!invitation) return signIn(say("invitation_wrong"));
  return enterWith(invitation, digits);
}

async function enterWith(invitation, digits) {
  signedOut();
  wantsToken = false;
  redraw = () => enterWith(invitation, digits);
  const waiting = h("div", { className: "card narrow" }, h("p", {}, say("invitation_loading")));
  main.replaceChildren(waiting);
  const who = { invitation, key: await signingKey(fromHex(digits)) };
  let about;
  try {
    about = await askAs(who, "GET", "invitation");
  } catch (error) {
    if (!waiting.isConnected) return;
    if (error instanceof WrongKey) return signIn(say("invitation_wrong"));
    const again = h("button", { type: "button" }, say("try_again"));
    again.onclick = redraw;
    waiting.replaceChildren(h("p", { className: "bad" }, anyProblem(error)), again);
    return;
  }
  if (!waiting.isConnected) return;
  const { account } = about;
  const name = h("input", { autocomplete: "username", spellcheck: false });
  const [passwords, password] = newPassword();
  let wasLost = false;
  const work = async () => {
    try {
      return await sendKey(who, "invitation", name.value, password(), wasLost);
    } catch (error) {
      wasLost ||= error instanceof NoAnswer;
      throw error;
    }
  };
  const describe = (error) =>
    error instanceof WrongKey ? say("invitation_wrong") : anyProblem(error);
  const [box] = entrance(
    say(account ? "save" : "register"),
    work,
    describe,
    h("h1", {}, say(account ? "reset_title" : "register_title")),
    h("p", { className: "help" }, say(account ? "reset_help" : `register_${about.role}`)),
    nameField(name, say("account_name"), account ? null : say("account_name_help")),
    passwords,
  );
  if (account) Object.assign(name, { value: account, readOnly: true });
  main.replaceChildren(box);
  (account ? box.querySelector("input[type=password]") : name).focus();
}

// ---------------------------------------------------------------- the page

// "+" is no name, so it stands for the page that makes a new one. So do those with "@".
const chosen = () => location.hash.slice(1);

function start() {
  redraw = start;
  leaveButton.hidden = false;
  const tab = (page, current, text) =>
    h("a", { href: `#${page}`, className: page === current ? "current" : "" }, text);
  const [tabs, drawTabs] = part(({ names, current, you }) => [
    names.map((name) => tab(name, current, name)),
    tab("+", current, `+ ${say("new_network")}`),
    you.role === "admin" ? tab(ALL_ACCOUNTS, current, say("accounts")) : [],
    you.name ? tab(MY_ACCOUNT, current, say("my_account", you.name)) : [],
  ]);
  const body = h("div");
  main.replaceChildren(h("nav", { ariaLabel: say("networks") }, tabs), body);

  let shown; // which network's page is in `body`
  let update;
  refresh = async () => {
    const turn = ++latest;
    try {
      // Soon it will ask again anyway.
      const look = (page) => ask("GET", page, undefined, false);
      const { you, networks, left_out } = await look("networks");
      const names = networks.map((network) => network.network);
      const pages = ["+", ...names];
      if (you.role === "admin") pages.push(ALL_ACCOUNTS);
      if (you.name) pages.push(MY_ACCOUNT);
      // Somebody new has no space yet.
      const current = pages.includes(chosen()) ? chosen() : (names[0] ?? "+");
      let data;
      if (current === ALL_ACCOUNTS) data = { ...(await look("accounts")), you };
      else if (names.includes(current)) {
        const [{ devices }, { rules }] = await Promise.all([
          look(`networks/${current}/devices`),
          look(`networks/${current}/rules`),
        ]);
        const status = networks.find((network) => network.network === current);
        // Only admins see the first one of the server.
        const isFirst = you.role === "admin" && status === networks[0];
        data = { status, devices, rules, isFirst, you };
      }
      // Meanwhile somebody may have chosen another network, or signed out.
      if (turn !== latest) return;
      if (toKeep !== null) {
        const wanted = toKeep;
        toKeep = null;
        // Without the check mark, one from before must go. It could be of another token.
        (wanted ? kept.save(me) : kept.forget()).then(
          () => (isKept = wanted),
          () => {
            message.textContent = say(wanted ? "not_kept" : "not_forgotten");
            message.hidden = false;
          },
        );
      }
      trouble.textContent = left_out.length > 0 ? say("left_out", left_out.join(" ")) : "";
      drawTabs({ names, current, you });
      if (shown !== current) {
        shown = current;
        const page =
          current === "+" ? newNetworkPage(networks)
          : current === ALL_ACCOUNTS ? accountsPage()
          : current === MY_ACCOUNT ? myAccountPage(you)
          : networkPage(current);
        body.replaceChildren(page.element);
        update = page.update;
      }
      update(data);
    } catch (error) {
      if (turn !== latest || error instanceof Outdated) return;
      if (error instanceof WrongKey) signIn(wrongKey());
      else trouble.textContent = say(error instanceof Busy ? "busy" : "offline");
    }
  };
  refresh();
}

// What members may do with each other, as the interface says it.
const MEMBERS_MAY = { nothing: [], ping: ["ping"], everything: ["ping", "tcp", "udp"] };
const membersMay = (status) =>
  Object.keys(MEMBERS_MAY).find((may) => String(MEMBERS_MAY[may]) === String(status.members_may));

const whoMayEnter = (chosen, isNew) =>
  choice(
    say("who_enters"),
    [
      { value: "key", text: say("by_key") + (isNew ? say("suggested") : ""), help: say("by_key_help") },
      { value: "approval", text: say("by_approval"), help: say("by_approval_help") },
    ],
    chosen,
  );

const whatMembersMay = (chosen, isNew) =>
  choice(
    say("members_may"),
    [
      { value: "nothing", text: say("may_nothing"), help: say("may_nothing_help") },
      { value: "ping", text: say("may_ping") + (isNew ? say("suggested") : ""), help: say("may_ping_help") },
      { value: "everything", text: say("may_everything"), help: say("may_everything_help") },
    ],
    chosen,
  );

function newNetworkPage(networks) {
  const name = h("input");
  const [who, admission] = whoMayEnter("key", true);
  const [what, may] = whatMembersMay("ping", true);
  // Not `required`: the browser cannot point at a field that is folded away.
  const prefix = h("input", { value: freePrefix(networks) });
  const element = form(
    async () => {
      const made = await ask("POST", "networks", {
        name: name.value,
        prefix: prefix.value.trim(),
        admission: admission(),
        members_may: MEMBERS_MAY[may()],
      });
      location.hash = made.network;
    },
    h("h1", {}, say("new_network")),
    nameField(name),
    who,
    what,
    h("details", {}, h("summary", {}, say("advanced")), field(say("prefix"), prefix, say("prefix_help"))),
    h("button", { type: "submit" }, say("create")),
  );
  element.className = "card narrow";
  return { element, update: () => {} };
}

/// A suggestion. Drawn at random, because everybody's home already uses the well-known ones.
function freePrefix(networks) {
  const taken = networks.map((network) => network.prefix);
  for (;;) {
    const [a, b] = crypto.getRandomValues(new Uint8Array(2));
    const prefix = `10.${64 + (a % 128)}.${b}.0/24`;
    if (!taken.includes(prefix)) return prefix;
  }
}

function networkPage(network) {
  const page = (rest) => `networks/${network}/${rest}`;
  const [title, drawTitle] = part(({ prefix, ahead, owner }) => [
    h("h1", {}, network, " ", h("small", {}, prefix, owner ? ` · ${say("made_by", owner)}` : "")),
    ahead ? h("p", { className: "bad" }, say("went_back")) : [],
  ]);
  const [adding, updateAdding, replaceKey] = addDeviceCard(page);
  const [waiting, drawWaiting] = part((data) => waitingCard(page, data));
  const [former, drawFormer] = part((data) => formerMembers(page, data));
  const [members, drawMembers] = part((data) => membersTable(page, data, replaceKey));
  const [rules, drawRules] = part((data) => rulesTable(page, data));
  const [ruleMaking, updateForm] = ruleForm(page);
  const [settings, drawSettings] = part((data) => settingsForm(network, data, replaceKey));
  const element = h(
    "div",
    {},
    title,
    waiting,
    adding,
    h("section", { className: "card" }, h("h2", {}, say("devices")), members, former),
    h(
      "section",
      { className: "card" },
      h("h2", {}, say("rules")),
      h("p", { className: "help" }, say("rules_help")),
      rules,
      ruleMaking,
    ),
    h("details", { className: "card" }, h("summary", {}, say("settings")), settings),
    logCard(page),
  );
  return {
    element,
    update({ status, devices, rules, isFirst, you }) {
      const approved = devices.filter((device) => device.state === "approved");
      const names = approved.map(({ id, name }) => ({ id, name }));
      const may = membersMay(status);
      const inState = (...states) => ({
        devices: devices
          .filter((device) => states.includes(device.state))
          .map(({ id, name, fingerprint, state }) => ({ id, name, fingerprint, state })),
        askAboutPing: may === "nothing",
      });
      const owner = status.owner === you.name ? null : status.owner;
      drawTitle({ prefix: status.prefix, ahead: status.devices_ahead.length > 0, owner });
      updateAdding(status, approved.length === 0);
      drawWaiting({ ...inState("pending"), keyLetsIn: status.admission === "key" });
      drawFormer(inState("rejected", "removed"));
      // The number of seconds changes all the time, what we say about it does not.
      drawMembers({
        devices: approved.map(({ id, name, address, fingerprint, seconds_since_asked }) => ({
          id, name, address, fingerprint, contact: contact(seconds_since_asked),
        })),
        keyLetsIn: status.admission === "key",
      });
      drawRules({ rules, names, may });
      updateForm(names);
      drawSettings({ admission: status.admission, may, isFirst, isEmpty: approved.length === 0 });
    },
  };
}

function contact(seconds) {
  if (seconds == null) return say("never");
  if (seconds < ONLINE_SECONDS) return say("online");
  if (seconds < 120) return say("silent", say("minutes", 1));
  if (seconds < 7200) return say("silent", say("minutes", Math.floor(seconds / 60)));
  return say("silent", say("hours", Math.floor(seconds / 3600)));
}

// Survives that the card is drawn again, for example because one more device asks.
const withoutPing = new Set();

function waitingCard(page, { devices, askAboutPing, keyLetsIn }) {
  if (devices.length === 0) return [];
  const rejectAll = async () => {
    if (!(await askFirst(say("reject_all_ask", devices.length), say("reject_all")))) return;
    for (const { id } of devices) {
      await ask("POST", page(`devices/${id}/reject`)).catch((error) => {
        // One of them has come in by the key meanwhile, so it is no longer one of these.
        if (error.word !== "wrong_state") throw error;
      });
    }
  };
  return h(
    "section",
    { className: "card waiting" },
    h("h2", {}, say("waiting")),
    // Otherwise somebody would wonder why the key did not let them in.
    keyLetsIn ? h("p", {}, say("waiting_key")) : null,
    h("p", { className: "help" }, say("waiting_help")),
    candidates(page, devices, askAboutPing),
    devices.length > 1 ? button(say("reject_all"), rejectAll, "quiet") : null,
  );
}

/// The admin can change their mind.
function formerMembers(page, { devices, askAboutPing }) {
  if (devices.length === 0) return [];
  return h(
    "details",
    {},
    h("summary", {}, say("former")),
    h("p", { className: "help" }, say("former_help")),
    candidates(page, devices, askAboutPing),
  );
}

/// If the space lets members ping each other anyway, nobody needs to be asked, and no rule for it.
function candidates(page, devices, askAboutPing) {
  const key = (device) => page(device.fingerprint);
  const card = (device) => {
    const box = h("input", { type: "checkbox", checked: !withoutPing.has(key(device)) });
    box.onchange = () => withoutPing[box.checked ? "delete" : "add"](key(device));
    const approve = async () => {
      // The server compares it, so this is the device that was on the screen.
      await ask("POST", page(`devices/${device.id}/approve`), { fingerprint: device.fingerprint });
      if (askAboutPing && box.checked) {
        const others = (await ask("GET", page("devices?state=approved"))).devices;
        await allow(page, [device.id], others.map((other) => other.id), "ping", true);
      }
    };
    return h(
      "div",
      { className: "device" },
      h("strong", {}, device.name),
      h("code", { className: "fingerprint" }, device.fingerprint),
      askAboutPing ? h("label", { className: "check" }, box, say("with_ping")) : null,
      h(
        "div",
        { className: "buttons" },
        button(say("approve"), approve),
        device.state === "pending"
          ? button(say("reject"), () => ask("POST", page(`devices/${device.id}/reject`)), "quiet")
          : null,
      ),
    );
  };
  return devices.map(card);
}

function membersTable(page, { devices, keyLetsIn }, replaceKey) {
  if (devices.length === 0) return h("p", {}, say("no_devices"));
  const rename = async (device) => {
    const name = prompt(say("rename_ask", device.name), device.name);
    if (name && name !== device.name) {
      await ask("PATCH", page(`devices/${device.id}`), { name });
    }
  };
  const remove = async (device) => {
    // Whoever still has the key can come back as somebody new, so that belongs to the question.
    const option = keyLetsIn ? say("also_replace") : null;
    const answer = await askFirst(say("remove_ask", device.name), say("remove"), option);
    if (!answer) return;
    // The key first, or the device could use it in between.
    if (answer.ticked) await replaceKey();
    await ask("DELETE", page(`devices/${device.id}`));
  };
  const row = (device) => [
    h("strong", {}, device.name),
    h("code", {}, device.address),
    h("span", { className: device.contact === say("online") ? "good" : "" }, device.contact),
    h("code", {}, device.fingerprint),
    h(
      "div",
      { className: "buttons" },
      button(say("rename"), () => rename(device), "quiet"),
      button(say("remove"), () => remove(device), "quiet"),
    ),
  ];
  return table(
    [say("name"), say("address"), say("state"), say("fingerprint"), ""],
    devices.map(row),
  );
}

/// What is on this server for people to download. It is there only if a proxy serves it.
const FILES = {
  windows: "MeshNet-Setup.exe",
  macos: "MeshNet.pkg",
  linux_x64: "meshnet-linux-x64.tar.gz",
  linux_arm64: "meshnet-linux-arm64.tar.gz",
};
/// One package for each CPU, whatever the distribution.
const LINUX_CPUS = { linux_x64: "x64 (Intel, AMD)", linux_arm64: "ARM64" };
/// Alpine and OpenWrt come without curl and sudo. There /tmp is used, as the disk of a router is small.
const LINUX_KINDS = [
  ["Linux: Debian, Ubuntu, Rocky Linux", "linux_get", (url, file, key) =>
    `curl -fO ${url} && tar xzf ${file} && sudo ./meshnet/install.sh ${key}`],
  ["Linux: Alpine, OpenWrt", "linux_get_root", (url, file, key) =>
    `cd /tmp && wget -O ${file} ${url} && tar xzf ${file} && ./meshnet/install.sh ${key}`],
];
let downloads;
const findDownloads = () =>
  (downloads ??= Promise.all(
    Object.entries(FILES).map(async ([system, file]) => {
      const answer = await fetch(`/download/${file}`, { method: "HEAD", cache: "no-store" }).catch(() => null);
      return [system, answer?.ok ? `/download/${file}` : null];
    }),
  ).then(Object.fromEntries));

/// Stays the same while devices come and go, so it does not close while somebody still reads it.
/// The key is asked for only when somebody wants to see it.
///
/// It can be replaced here, by another browser, or on the server. The status says when, with a
/// number that changes. Then the old one disappears at once, whether or not we get the new one.
function addDeviceCard(page) {
  const content = h("div");
  const details = h("details", { className: "card" }, h("summary", {}, say("add_device")), content);
  let status, drawn;
  // Of whoever asked last. An earlier answer that comes later could be the key from before.
  let turn = 0;
  let isAsking = false;
  let isReplacing = false;
  const about = ({ key_id, join, admission }) => [key_id, join, admission].join();
  const hide = () => {
    turn += 1;
    isAsking = false;
    drawn = undefined;
    content.replaceChildren(h("p", { className: "help" }, say("key_loading")));
  };
  const show = async () => {
    if (!details.open || isReplacing) return;
    const mine = (turn += 1);
    isAsking = true;
    // From before the question. If the key is replaced in between, the next status differs.
    const asked = about(status);
    try {
      const { secret: key, problem } = await ask("GET", page("key")).catch((error) => {
        if (error instanceof Refused) return { problem: error.message };
        throw error;
      });
      const found = await findDownloads();
      if (mine !== turn) return;
      drawn = asked;
      content.replaceChildren(...addDevice(status, key, problem, found).filter(Boolean));
      settle();
    } catch {
      // The next refresh tries again.
    } finally {
      if (mine === turn) isAsking = false;
    }
  };
  details.ontoggle = show;
  const update = (now, isEmpty) => {
    const isFirst = status === undefined;
    status = now;
    if (isFirst) details.open = isEmpty;
    if (drawn !== undefined && drawn !== about(status)) hide();
    if (!isFirst && drawn === undefined && !isAsking) show();
  };
  /// If no answer comes, nobody knows which key counts. So the old one goes before we ask.
  const replace = async () => {
    isReplacing = true;
    hide();
    try {
      await ask("POST", page("key"));
    } finally {
      isReplacing = false;
    }
  };
  return [details, update, replace];
}

function addDevice({ join, admission }, key, problem, found) {
  const [, address] = join.match(/^https?:\/\/([^#]*)/);
  const isUnreachable = /^(127\.|localhost|\[::1\]|<)/.test(address);
  const warning = isUnreachable ? h("p", { className: "bad" }, say("no_public_join", address)) : null;
  if (!key) return [warning, h("p", { className: "bad" }, problem)];
  const link = (system, text) =>
    found[system]
      ? h("a", { className: "button", href: found[system], download: "" }, say("download_for", text))
      : null;
  const nothing = !found.windows && !found.macos;
  const cpus = Object.keys(LINUX_CPUS).filter((system) => found[system]);
  const linux = cpus.length
    ? LINUX_KINDS.flatMap(([title, help, command]) => [
        h("h3", {}, title),
        h("p", { className: "help" }, say(help)),
        ...cpus.flatMap((system) => [
          h("small", {}, LINUX_CPUS[system]),
          copyable(command(location.origin + found[system], FILES[system], key)),
        ]),
      ])
    : [
        h("h3", {}, "Linux"),
        h("p", { className: "help" }, say("linux_unpacked")),
        copyable(`sudo ./meshnet/install.sh ${key}`),
      ];
  return [
    warning,
    h("h3", {}, say("space_key")),
    copyable(key),
    h("p", { className: "help" }, say(admission === "key" ? "key_opens" : "key_asks")),
    h("h3", {}, "Windows, macOS"),
    h(
      "ol",
      {},
      h(
        "li",
        {},
        say("step_get"),
        h("div", { className: "buttons" }, link("windows", "Windows"), link("macos", "macOS (Apple silicon)")),
        nothing ? h("p", { className: "help" }, say("no_downloads")) : null,
        ["macos", "windows"].map((system) =>
          found[system] || nothing ? h("p", { className: "help" }, say(`unsigned_${system}`)) : null,
        ),
      ),
      h("li", {}, say("step_paste")),
      admission === "approval" ? h("li", {}, say("step_approve")) : null,
    ),
    ...linux,
    h(
      "div",
      { className: "buttons" },
      cpus.map((system) => link(system, `Linux ${LINUX_CPUS[system]}`)),
    ),
    h("p", { className: "help" }, say("linux_installed")),
    copyable(`sudo meshnet join ${key}`),
  ];
}

/// What a space is like, and its end.
function settingsForm(network, { admission, may, isFirst, isEmpty }, replaceKey) {
  const [who, chosenAdmission] = whoMayEnter(admission);
  const [what, chosenMay] = whatMembersMay(may);
  const save = () =>
    ask("PATCH", `networks/${network}`, {
      admission: chosenAdmission(),
      members_may: MEMBERS_MAY[chosenMay()],
    });
  const replace = async () => {
    if (await askFirst(say("replace_ask"), say("replace_key"))) await replaceKey();
  };
  const remove = async () => {
    if (!(await askFirst(say("delete_ask", network), say("delete_space")))) return;
    await ask("DELETE", `networks/${network}`);
    location.hash = "";
  };
  const deleting = button(say("delete_space"), remove, "quiet");
  deleting.disabled = isFirst || !isEmpty;
  const why = isFirst ? "delete_first" : isEmpty ? "delete_help" : "delete_members";
  return [
    form(save, who, what, h("button", { type: "submit" }, say("save"))),
    h("h3", {}, say("space_key")),
    h("p", { className: "help" }, say("replace_help")),
    button(say("replace_key"), replace, "quiet"),
    h("h3", {}, say("delete_space")),
    h("p", { className: "help" }, say(why)),
    deleting,
  ];
}

function rulesTable(page, { rules, names, may }) {
  // What the space allows is not a rule, so nobody would find it in the list.
  const anyway = may === "nothing" ? [] : h("p", {}, say(`anyway_${may}`));
  if (rules.length === 0) return may === "nothing" ? h("p", {}, say("no_rules")) : anyway;
  const name = (id) => names.find((device) => device.id === id)?.name ?? `#${id}`;
  const place = (to) =>
    typeof to === "object" ? say("behind", to.prefix, name(to.gateway)) : name(to);
  const row = (rule) => [
    name(rule.source),
    place(rule.destination),
    h("code", {}, rule.service),
    button(say("remove"), () => ask("DELETE", page(`rules/${rule.id}`)), "quiet"),
  ];
  return [anyway, table([say("from"), say("to"), say("service"), ""], rules.map(row))];
}

const EVERY = "all";

/// It stays the same while devices come and go, or it would forget what is chosen already.
function ruleForm(page) {
  let names = [];
  const [from, to] = [h("select", { required: true }), h("select", { required: true })];
  const kind = h("select", {}, ["ping", "tcp", "udp"].map((word) => h("option", {}, word)));
  const port = h("input", { pattern: "[0-9]+(-[0-9]+)?", size: 12, disabled: true });
  kind.onchange = () => (port.disabled = kind.value === "ping");
  const both = h("input", { type: "checkbox" });
  const ids = (select) =>
    select.value === EVERY ? names.map((device) => device.id) : [Number(select.value)];
  const work = async () => {
    if (from.value === to.value && from.value !== EVERY) throw new Refused(say("need_two"));
    const service = port.disabled || !port.value ? kind.value : `${kind.value}/${port.value}`;
    await allow(page, ids(from), ids(to), service, both.checked);
  };
  const row = h(
    "div",
    { className: "row" },
    field(say("from"), from),
    field(say("to"), to),
    field(say("service"), kind),
    field(say("port"), port, say("port_help")),
    h("label", { className: "check" }, both, say("both_ways")),
    h("button", { type: "submit" }, say("allow")),
  );
  const tooFew = h("p", { className: "help" }, say("too_few"));
  const update = (devices) => {
    if (JSON.stringify(devices) === JSON.stringify(names) && from.length > 0) return;
    names = devices;
    row.hidden = names.length < 2;
    tooFew.hidden = !row.hidden;
    for (const select of [from, to]) {
      const before = select.value;
      select.replaceChildren(
        h("option", { value: "" }, "–"),
        ...names.map((device) => h("option", { value: device.id }, device.name)),
        h("option", { value: EVERY }, say("all")),
      );
      // Empty if that device is gone. Then somebody must choose again.
      select.value = [...select.options].some((o) => o.value === before) ? before : "";
    }
  };
  return [h("div", {}, tooFew, form(work, row)), update];
}

/// One rule for each pair and direction. Those that exist already stay as they are.
async function allow(page, sources, destinations, service, both) {
  const pairs = sources
    .flatMap((source) => destinations.map((destination) => [source, destination]))
    .filter(([source, destination]) => source !== destination);
  for (const [source, destination] of pairs) {
    await ask("POST", page("rules"), { source, destination, service });
    if (both) await ask("POST", page("rules"), { source: destination, destination: source, service });
  }
}

function logCard(page) {
  const list = h("div");
  const details = h("details", { className: "card" }, h("summary", {}, say("log")), list);
  details.ontoggle = async () => {
    if (!details.open) return;
    try {
      const { entries } = await ask("GET", page("audit"));
      const row = (entry) => [
        new Date(entry.at * 1000).toLocaleString(),
        entry.actor,
        `${entry.action}: ${entry.detail}`,
      ];
      list.replaceChildren(table([say("time"), say("who"), say("what")], entries.map(row)));
    } catch {
      list.textContent = say("offline");
    }
  };
  return details;
}

// ---------------------------------------------------------------- accounts

const ALL_ACCOUNTS = "@accounts";
const MY_ACCOUNT = "@me";

/// For admins: who may use this page, and who may register.
function accountsPage() {
  const made = h("div");
  /// The only time that anybody sees it: the server tells it once.
  const invite = async (what) => {
    made.replaceChildren();
    const { secret, account } = await ask("POST", "invitations", what);
    made.replaceChildren(
      h("section", { className: "card waiting" },
        h("h2", {}, account ? say("link_for", account) : say("link_new")),
        copyable(`${location.origin}/${INVITED}${secret}`),
        h("p", { className: "help" }, say("link_help")),
        isLocal(location.hostname) ? h("p", { className: "bad" }, say("link_local")) : null),
    );
    // It can be out of sight, if the button was far down in a long list.
    made.scrollIntoView({ block: "nearest" });
  };
  const [who, role] = choice(
    say("role"),
    [
      { value: "user", text: say("role_user") + say("suggested"), help: say("role_user_help") },
      { value: "admin", text: say("role_admin"), help: say("role_admin_help") },
    ],
    "user",
  );
  const inviting = form(
    () => invite({ role: role() }),
    who,
    h("button", { type: "submit" }, say("invite")),
  );
  const [list, drawList] = part((data) => accountsTable(data, invite));
  const [open, drawOpen] = part((invitations) => invitationsTable(invitations));
  const element = h(
    "div",
    {},
    h("h1", {}, say("accounts")),
    made,
    h("section", { className: "card" }, h("h2", {}, say("invite_title")),
      h("p", { className: "help" }, say("invite_help")), inviting, open),
    h("section", { className: "card" }, h("h2", {}, say("who_has_one")), list),
  );
  return {
    element,
    update({ accounts, invitations, you }) {
      drawList({ accounts, you });
      drawOpen(invitations);
    },
  };
}

function accountsTable({ accounts, you }, invite) {
  if (accounts.length === 0) return h("p", {}, say("no_accounts"));
  const remove = async ({ name }) => {
    if (await askFirst(say("remove_account_ask", name), say("remove"))) {
      await ask("DELETE", `accounts/${name}`);
    }
  };
  const row = (account) => [
    [h("strong", {}, account.name), account.name === you.name ? ` ${say("that_is_you")}` : ""],
    say(`role_${account.role}`),
    account.networks.join(", ") || "–",
    account.is_locked ? h("span", { className: "bad" }, say("locked")) : say("can_sign_in"),
    h("div", { className: "buttons" },
      button(say("password_link"), () => invite({ account: account.name }), "quiet"),
      button(say("remove"), () => remove(account), "quiet")),
  ];
  return table([say("name"), say("role"), say("networks"), say("account_state"), ""], accounts.map(row));
}

function invitationsTable(invitations) {
  if (invitations.length === 0) return [];
  const row = ({ id, role, account, expires_at }) => [
    `${id}`,
    account ? say("link_for", account) : `${say("link_new")} (${say(`role_${role}`)})`,
    new Date(expires_at * 1000).toLocaleString(),
    button(say("withdraw"), () => ask("DELETE", `invitations/${id}`), "quiet"),
  ];
  return [
    h("h3", {}, say("open_invitations")),
    table([say("number"), say("what_for"), say("expires"), ""], invitations.map(row)),
  ];
}

/// For whoever is signed in with an account.
function myAccountPage({ name, role }) {
  const old = h("input", { type: "password", required: true, autocomplete: "current-password" });
  // For password managers, which would otherwise not know whose password this is.
  const whose = h("input", { value: name, autocomplete: "username", hidden: true });
  const [passwords, password] = newPassword();
  const done = h("p", { className: "good", role: "status" });
  let wasLost = false;
  const work = async () => {
    done.textContent = "";
    // Not with the key that the page has: whoever finds it open shall not be able to do this.
    const who = { name, key: await signingKey(await passwordKey(name, old.value)) };
    const used = me;
    // The page asks for nothing until we know which key counts. With the old one, it would hear that
    // the password is wrong, and sign out.
    const [usual, pause] = [refresh, async () => {}];
    refresh = pause;
    latest += 1;
    try {
      const next = await sendKey(who, "password", name, password(), wasLost);
      if (used !== me) throw new Outdated();
      me = next;
    } catch (error) {
      wasLost ||= error instanceof NoAnswer;
      if (error instanceof WrongKey) throw new Refused(say("old_password_wrong"));
      throw error;
    } finally {
      if (refresh === pause) refresh = usual;
    }
    if (isKept) await kept.save(me);
    changing.reset();
    done.textContent = say("password_changed");
  };
  const changing = form(
    work,
    whose,
    field(say("old_password"), old),
    passwords,
    h("button", { type: "submit" }, say("change_password")),
    done,
  );
  const element = h(
    "div",
    { className: "card narrow" },
    h("h1", {}, name),
    h("p", { className: "help" }, say(`role_${role}_self`)),
    h("h2", {}, say("change_password")),
    changing,
  );
  return { element, update: () => {} };
}

// ---------------------------------------------------------------- beginning

const languageButton = document.getElementById("language");
function drawHeader() {
  languageButton.textContent = say("language");
  leaveButton.textContent = say("leave");
}
languageButton.onclick = () => {
  changeLanguage();
  drawHeader();
  // Loading the page anew could forget the key.
  redraw();
};
leaveButton.onclick = signOut;
window.onhashchange = () => {
  if (location.hash.startsWith(INVITED)) return openInvitation();
  message.hidden = true;
  refresh();
};

drawHeader();
// A store that cannot be opened is one without a key.
const found = (await kept.load().catch(() => null)) ?? null;
isKept = found !== null;
if (location.hash.startsWith(INVITED)) openInvitation();
else if (found) {
  me = found;
  start();
} else signIn();

(async () => {
  for (;;) {
    await sleep(ASK_EVERY / 1000);
    // Nobody looks at a page in the background.
    if (!document.hidden) await refresh();
  }
})();
