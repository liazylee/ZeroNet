// The window. It asks the service every second and draws what has changed. What it may ask, and
// what the answers mean, is in contracts/local-ipc/README.md under "Commands".
//
// Names and explanations come from other people. They go into the page as text, never as HTML.
import { changeLanguage, say } from "./words.js";

const LOOK_EVERY = 1000;
/// As long as the service may take to start, or to come back during an update.
const PATIENCE = 15000;
/// A service that is busy for a moment is no reason to empty the window.
const BLINK = 3000;
/// For the second half of a double click, after the buttons have changed.
const SETTLE = 600;
/// Every device is asked at least every five seconds, so several answers were lost.
const SILENT_SECONDS = 20;
/// A relay that was lost a moment ago is often back before anybody has read about it.
const RELAY_SECONDS = 10;

const MAC = navigator.userAgent.includes("Mac");

const main = document.getElementById("main");
const languageButton = document.getElementById("language");
const question = document.getElementById("question");

// ---------------------------------------------------------------- what is known

/// The last state that the service has told, `null` before the first one.
let state = null;
/// Why there is no newer one: `{ kind, text, since }`.
let trouble = null;
/// `null`, `"asking"`, or `{ kind, text }` if the service could not be started.
let starting = null;
/// What became of the last button, as a function, because the language can change.
let message = null;
/// Whether the form for one more space is open.
let adding = false;
/// A command is on its way.
let busy = false;
/// The text that was copied a moment ago.
let copied = null;
/// Counts the questions, so that an answer that comes late does not undo a newer one.
let latest = 0;

// ---------------------------------------------------------------- asking the service

/// Characters that nobody sees, but that turn around or hide the text beside them.
const INVISIBLE = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g;

async function post(path, body) {
  try {
    const answer = await fetch(path, { method: "POST", body });
    return JSON.parse(await answer.text(), (_, value) =>
      typeof value === "string" ? value.replace(INVISIBLE, "\ufffd") : value,
    );
  } catch (error) {
    return { trouble: "misfit", text: String(error) };
  }
}

function take({ reply, trouble: kind, text }) {
  if (reply) {
    state = reply.state;
    trouble = starting = null;
  } else {
    const since = trouble?.kind === kind ? trouble.since : Date.now();
    trouble = { kind, text, since };
  }
  draw();
}

async function look() {
  const mine = ++latest;
  const answer = await post("/ask", JSON.stringify({ do: "look" }));
  if (mine !== latest) return;
  const firstTime = !state && !trouble;
  take(answer);
  // Whoever opens this window wants to be connected.
  if (firstTime && trouble?.kind === "not_running") start();
}

/// Tells the service to do something. `false` if it did not.
async function act(command) {
  latest += 1;
  busy = true;
  message = null;
  draw();
  const answer = await post("/ask", JSON.stringify(command));
  latest += 1;
  busy = false;
  const refused = answer.reply?.refused;
  if (refused) message = () => refusal(refused);
  else if (!answer.reply) message = () => say("not_done");
  take(answer);
  return message === null;
}

function refusal({ kind, text }) {
  const known = ["not_allowed", "bad_key", "bad_name", "no_space", "unknown_space", "not_understood"];
  return known.includes(kind) ? say(`refused_${kind}`) : say("refused_failed", text);
}

/// On macOS this waits until somebody has typed the password, or has refused to.
async function start() {
  starting = "asking";
  draw();
  const answer = await post("/start", say("password_prompt"));
  // It may have answered in the meantime.
  if (starting !== "asking") return;
  starting = answer.trouble ? { kind: answer.trouble, text: answer.text } : null;
  if (trouble) trouble.since = Date.now();
  draw();
}

// ---------------------------------------------------------------- drawing

function h(tag, properties = {}, ...children) {
  const element = Object.assign(document.createElement(tag), properties);
  element.append(...children.flat(Infinity).filter((child) => child != null && child !== false));
  return element;
}

/// Makes `old` look like `fresh`, but keeps what is there already. So a button does not vanish
/// under the mouse each second, and half a key stays in its field. An element with an `id`
/// never turns into another one.
function update(old, fresh) {
  if (old.nodeType === Node.TEXT_NODE) {
    if (old.data !== fresh.data) old.data = fresh.data;
    return;
  }
  for (const { name } of [...old.attributes]) {
    if (!fresh.hasAttribute(name)) old.removeAttribute(name);
  }
  for (const { name, value } of fresh.attributes) {
    if (old.getAttribute(name) !== value) old.setAttribute(name, value);
  }
  for (const event of ["onclick", "onsubmit", "onkeydown"]) old[event] = fresh[event];

  const wanted = [...fresh.childNodes];
  const ids = new Set(wanted.map((child) => child.id).filter(Boolean));
  for (const child of [...old.children]) if (child.id && !ids.has(child.id)) child.remove();
  const named = new Map([...old.children].map((child) => [child.id, child]));
  wanted.forEach((child, place) => {
    const here = old.childNodes[place];
    const mine = child.id ? named.get(child.id) : here;
    if (mine?.nodeName !== child.nodeName || (mine.id ?? "") !== (child.id ?? "")) {
      old.insertBefore(child, here ?? null);
    } else {
      if (mine !== here) old.insertBefore(mine, here);
      update(mine, child);
    }
  });
  while (old.childNodes.length > wanted.length) old.lastChild.remove();
}

let shape;
let settling;

function draw() {
  update(main, h("main", { id: "main" }, screen()));
  languageButton.textContent = say("language");
  // Buttons may be elsewhere now, and this click was meant for what was there before.
  const now = JSON.stringify([
    trouble?.kind, state?.phase, state?.joining?.phase, state?.spaces.map(({ id }) => id), adding,
  ]);
  if (now === shape) return;
  if (shape !== undefined) {
    document.body.classList.add("settling");
    clearTimeout(settling);
    settling = setTimeout(() => document.body.classList.remove("settling"), SETTLE);
  }
  shape = now;
}

const p = (...text) => h("p", {}, ...text);
const help = (text) => h("p", { className: "help" }, text);
const buttons = (...children) => h("div", { className: "buttons" }, children);
const button = (text, onclick, className = "") =>
  h("button", { type: "button", className, disabled: busy, onclick }, text);
/// The words of the service, or of the system. They are in the language of whoever wrote them.
const said = (text, word = "service_says") =>
  text ? h("p", { className: "help said" }, say(word, text)) : null;

/// `tone` is the colour of the dot.
const card = (tone, title, ...children) =>
  h("section", { id: "state", className: `card ${tone}` }, h("h1", { role: "status" }, title), children);

function screen() {
  const known = state && !(trouble && Date.now() - trouble.since >= BLINK);
  const body = known ? stateScreen(state) : trouble ? troubleScreen(trouble) : null;
  // The form has a place for it where people look, and may be far down.
  const hasForm = known && state.may_change && (adding || state.phase === "no_space");
  return [!hasForm && alert(), body];
}

const alert = () => message && h("p", { id: "message", className: "alert", role: "alert" }, message());

// ---------------------------------------------------------------- without the service

function troubleScreen({ kind, text, since }) {
  const waited = Date.now() - since >= PATIENCE;
  const onItsWay = () => card("busy", say("starting"), p(say("starting_help")));
  switch (kind) {
    case "not_running":
      if (starting === "asking" && MAC) {
        return card("busy", say("asking_password"), p(say("asking_password_help")));
      }
      if (starting?.kind === "not_installed") {
        const installer = MAC ? "MeshNet.pkg" : "MeshNet-Setup.exe";
        return card("bad", say("not_installed"), p(say("not_installed_help", installer)));
      }
      if (starting === "asking" || (!starting && !waited)) return onItsWay();
      return card(
        "bad",
        say("not_running"),
        starting?.kind === "cancelled" && p(say("start_cancelled")),
        p(say("not_running_help")),
        MAC && starting?.kind !== "cancelled" && p(say("mac_switched_off")),
        starting?.kind === "failed" && said(starting.text, "start_failed"),
        buttons(button(say("start"), start)),
      );
    case "silent":
      return state || waited ? card("bad", say("silent"), p(say("silent_help"))) : onItsWay();
    case "no_access":
      return card("bad", say("no_access"), p(say("no_access_help")));
    default:
      return card("bad", say("misfit"), p(say("misfit_help")), said(text, "start_failed"));
  }
}

// ---------------------------------------------------------------- with the service

function stateScreen(state) {
  const { phase, joining, status, spaces, may_change: may } = state;
  return [
    phase !== "no_space" ? stateCard(state)
      : may ? h("section", { id: "join", className: "card" }, h("h2", {}, say("join_title")),
        help(say("join_help")), joinForm(state))
      : h("section", { id: "join", className: "card" }, help(say("no_right_to_join"))),
    joining && joiningCard(state),
    status && devicesCard(status.peers),
    status && notesCard(status),
    spaces.length > 0 && spacesCard(state),
    h("footer", { id: "footer" }, p(say("footer")), p(say("version", state.release))),
  ];
}

/// The admin gives a space its name. Before the first answer only its server is known.
const nameOf = ({ name, server }) => name ?? server.replace(/:443$/, "");

function stateCard(state) {
  const { phase, why, space, status, device, may_change: may } = state;
  const tones = { connected: "good", connecting: "busy", waiting: "busy", paused: "off", cut_off: "warn" };
  const titles = ["waiting", "connected", "paused", "cut_off", "refused", "failed"];
  const title = phase === "connecting" ? say("connecting", nameOf(space))
    : say(titles.includes(phase) ? phase : "problem");
  return card(
    tones[phase] ?? "bad",
    title,
    explanation(phase, nameOf(space), why, device),
    phase === "connected" && h(
      "dl",
      {},
      h("dt", {}, say("this_computer")),
      // The admin may have given it another name than the one it asked for.
      h("dd", {}, h("strong", {}, status?.device.name ?? device.name)),
      status && [h("dt", {}, say("address")), h("dd", {}, copyable(status.device.address))],
      h("dt", {}, say("space")),
      h("dd", {}, nameOf(space)),
    ),
    may && phase === "paused" && buttons(button(say("resume"), () => act({ do: "resume" }))),
    may && phase === "connected" &&
      buttons(button(say("pause"), () => act({ do: "pause" }), "quiet")),
  );
}

/// What a phase means and what to do, for the space in use and for the one that comes next.
function explanation(phase, space, why, { fingerprint }) {
  const mark = fingerprint && h("code", { className: "fingerprint" }, fingerprint);
  switch (phase) {
    case "connecting":
      return why ? [p(say("connecting_trouble")), said(why)] : p(say("connecting_help"));
    case "waiting":
      return [p(say("waiting_help", space)), mark, p(say("waiting_then"))];
    case "connected":
      return said(why);
    case "paused":
      return p(say("paused_help"));
    case "cut_off":
      return [p(say("cut_off_help", space)), p(say("cut_off_do"))];
    case "refused":
      return [p(say("refused_help", space)), mark];
    case "failed":
      return [p(say("failed_help")), said(why)];
    default:
      return [p(say("problem_help")), said(why)];
  }
}

function joiningCard({ joining, space, device, may_change: may }) {
  return h(
    "section",
    { id: "joining", className: "card note" },
    h("h2", {}, say("joining", nameOf(joining.space))),
    joining.phase === "refused" && p(h("strong", {}, say("refused"))),
    explanation(joining.phase, nameOf(joining.space), joining.why, device),
    space && help(say("joining_stays", nameOf(space))),
    // To take the one in use once more is to give up the new one.
    may && space &&
      buttons(button(say("cancel"), () => act({ do: "use", space: space.id }), "quiet")),
  );
}

// ---------------------------------------------------------------- devices

function devicesCard(peers) {
  const online = (peer) => (peer.last_answer_seconds ?? Infinity) < SILENT_SECONDS;
  const sorted = [...peers].sort(
    (a, b) => online(b) - online(a) || a.name.localeCompare(b.name) || a.address.localeCompare(b.address),
  );
  const row = (peer) =>
    h(
      "li",
      { id: `device-${peer.address}`, className: online(peer) ? "good" : "off" },
      h("span", { className: "dot" }),
      h(
        "div",
        {},
        h("strong", {}, peer.name),
        h("small", {}, parts(online(peer) ? isThere(peer) : isGone(peer))),
      ),
      copyable(peer.address),
    );
  return h(
    "section",
    { id: "devices", className: "card" },
    h("h2", {}, say("devices")),
    peers.length > 0 ? h("ul", {}, sorted.map(row)) : help(say("no_devices")),
  );
}

/// Lines break between the parts, not inside of them.
const parts = (texts) =>
  texts.map((text, i) => [i > 0 && " · ", h("span", { className: "part" }, text)]);

function isThere({ path, round_trip_ms: ms }) {
  if (!path) return [say("online"), say("no_way")];
  const way = say(path.kind === "relay" ? "relayed" : "direct");
  if (ms == null) return [say("online"), way];
  const speed = ms < 20 ? "very_fast" : ms < 80 ? "fast" : ms < 250 ? "slow" : "very_slow";
  return [say("online"), way, say(speed, Math.max(1, Math.round(ms)))];
}

const isGone = ({ last_answer_seconds: seconds }) => [
  say("offline"),
  seconds == null ? say("never_seen") : say("seen", duration(seconds)),
];

function duration(seconds) {
  if (seconds < 60) return say("seconds", seconds);
  if (seconds < 7200) return say("minutes", Math.floor(seconds / 60));
  if (seconds < 172800) return say("hours", Math.floor(seconds / 3600));
  return say("days", Math.floor(seconds / 86400));
}

function copyable(text) {
  return [
    h("code", {}, text),
    " ",
    h("button", { type: "button", className: "quiet", onclick: () => copy(text) },
      say(copied === text ? "copied" : "copy")),
  ];
}

/// The old way. The new one, `navigator.clipboard`, does not exist for a page like this on macOS.
function copy(text) {
  const field = h("textarea", { className: "clipboard", value: text, readOnly: true });
  document.body.append(field);
  field.select();
  if (document.execCommand("copy")) copied = text;
  field.remove();
  draw();
  setTimeout(() => {
    copied = null;
    draw();
  }, 1500);
}

// ---------------------------------------------------------------- what else is wrong

function notesCard({ relay, clashes }) {
  const notes = [];
  if (relay?.state === "not_connected" && (relay.problem || relay.for_seconds >= RELAY_SECONDS)) {
    const kinds = ["unreachable", "silent", "not_proven", "tls_failed", "not_a_relay", "login_refused"];
    const kind = kinds.find((known) => known === relay.problem?.kind);
    notes.push(p(say("relay_away", say(`relay_${kind ?? "trying"}`))));
  }
  for (const { network, interface: name, overlap } of clashes ?? []) {
    const kinds = ["same", "inside_ours", "around_ours"];
    if (!kinds.includes(overlap)) continue;
    notes.push(p(say(`clash_${overlap}`, network, name ?? say("several_cards"))));
  }
  if (notes.length === 0) return null;
  return h("section", { id: "notes", className: "card note" }, h("h2", {}, say("notes")), notes);
}

// ---------------------------------------------------------------- spaces

function spacesCard(state) {
  const { phase, space, joining, spaces, may_change: may } = state;
  const row = (one) => {
    const inUse = one.id === space?.id;
    const next = one.id === joining?.space.id;
    const about = [one.name && one.server.replace(/:443$/, ""), inUse && say("in_use"),
      next && say("comes_next")];
    return h(
      "li",
      { id: `space-${one.id}` },
      h("div", {}, h("strong", {}, nameOf(one)), h("small", {}, parts(about.filter(Boolean)))),
      may && !inUse && !next &&
        button(say("use"), () => act({ do: "use", space: one.id }), "quiet"),
      may && button(say("remove"), () => remove(one, inUse), "quiet"),
    );
  };
  return h(
    "section",
    { id: "spaces", className: "card" },
    h("h2", {}, say("spaces")),
    help(say(may ? "spaces_help" : "look_only")),
    h("ul", {}, spaces.map(row)),
    may && phase !== "no_space" && (adding
      ? h("div", { id: "adding" }, h("h2", {}, say("join_another")), joinForm(state))
      : buttons(button(say("join_another"), openForm, "quiet"))),
  );
}

function openForm() {
  adding = true;
  message = null;
  draw();
  document.getElementById("key").focus();
}

function closeForm() {
  adding = false;
  message = null;
  draw();
}

function joinForm({ device }) {
  const join = async (event) => {
    event.preventDefault();
    const { key, device_name: name } = event.currentTarget.elements;
    // People also copy the whole command, and mail programs break long lines.
    const pure = key.value.replace(/^\s*(sudo\s+)?meshnet\s+join\s+/, "").replace(/\s+/g, "");
    if (await act({ do: "join", key: pure, name: name.value.trim() || undefined })) closeForm();
  };
  // A key is one line, although the field has more.
  const onkeydown = (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    event.currentTarget.form.requestSubmit();
  };
  const plain = { autocomplete: "off", spellcheck: false, required: true };
  return h(
    "form",
    { onsubmit: join },
    h("label", {}, say("key"),
      h("textarea", { ...plain, id: "key", name: "key", rows: 3, placeholder: say("key_example"), onkeydown })),
    h("label", {}, say("device_name"),
      // `defaultValue`, so that it does not overwrite what somebody has typed.
      h("input", { ...plain, id: "device_name", name: "device_name", maxLength: 63, defaultValue: device.name }),
      h("small", {}, say("device_name_help"))),
    help(say("trust")),
    alert(),
    buttons(
      h("button", { type: "submit", disabled: busy }, say("join")),
      adding && button(say("cancel"), closeForm, "quiet"),
    ),
  );
}

function remove(space, inUse) {
  const [title, text, more, no, yes] = question.querySelectorAll("h2, p, button");
  title.textContent = say("remove_ask", nameOf(space));
  text.textContent = say(inUse ? "remove_in_use" : "remove_other");
  more.textContent = say("remove_tell");
  no.textContent = say("cancel");
  yes.textContent = say("remove");
  no.onclick = () => question.close();
  yes.onclick = () => {
    question.close();
    act({ do: "leave", space: space.id });
  };
  question.showModal();
}

// ---------------------------------------------------------------- beginning

languageButton.onclick = () => {
  changeLanguage();
  draw();
};

// The browser's own menu offers to reload, print and save. Where there is text to copy or a
// place to paste, it is useful.
document.addEventListener("contextmenu", (event) => {
  const useful = event.target.closest("input, textarea") || !getSelection().isCollapsed;
  if (!useful) event.preventDefault();
});

let wake = () => {};
document.addEventListener("visibilitychange", () => wake());

(async () => {
  draw();
  for (;;) {
    // Nobody looks at a window in the background, and a command brings its own answer.
    if (!document.hidden && !busy) await look();
    await new Promise((resolve) => {
      wake = resolve;
      setTimeout(resolve, LOOK_EVERY);
    });
  }
})();
