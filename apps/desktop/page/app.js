// The window. It asks the service every second and draws what has changed. What it may ask, and
// what the answers mean, is in contracts/local-ipc/README.md under "Commands".
//
// Names and explanations come from other people. They go into the page as text, never as HTML.
import { findKeys, isTooLong } from "./key.js";
import { changeLanguage, say } from "./words.js";

const LOOK_EVERY = 1000;
/// An answer older than this says nothing about now. So a service that is busy for a moment does
/// not empty the window, and "Connected" ends less than five seconds after the last answer.
const FRESH = 4000;
/// How often the window looks at the clock while nobody answers.
const TICK = 500;
/// As long as the service may take to start.
const PATIENCE = 15000;
/// For the second half of a double click, after the buttons have changed.
const SETTLE = 1000;
/// Every device is asked at least every five seconds, so several answers were lost.
const SILENT_SECONDS = 20;
/// A relay that was lost a moment ago is often back before anybody has read about it.
const RELAY_SECONDS = 10;

const MAC = navigator.userAgent.includes("Mac");

const main = document.getElementById("main");
const languageButton = document.getElementById("language");
const question = document.getElementById("question");

// ---------------------------------------------------------------- what is known

/// The last state that the service has told, `null` before the first one, and when that was.
let state = null;
let stateAt = 0;
/// Why there is no newer one: `{ kind, text }`.
let trouble = null;
/// What became of starting the service: `null`, `{ step: "asking" }`, `{ step: "waiting", since }`
/// or `{ step: "failed", kind, text }`.
let starting = null;
/// What became of the last button: `{ words, passing }`. The words are a function, because the
/// language can change. If they are `passing`, the next answer of the service ends them.
let message = null;
/// Whether the form for one more space is open.
let adding = false;
/// A command is on its way.
let busy = false;
/// The text that was copied a moment ago.
let copied = null;
/// Counts the questions, so that an answer that comes late does not undo a newer one.
let latest = 0;
const opened = Date.now();

/// Not if the clock of this computer was set back, either.
const isFresh = () => state !== null && Math.abs(Date.now() - stateAt) < FRESH;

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
    stateAt = Date.now();
    trouble = starting = null;
    if (message?.passing) message = null;
  } else {
    trouble = { kind, text };
  }
  draw();
}

let isFirst = true;

async function look() {
  const mine = ++latest;
  const answer = await post("/ask", JSON.stringify({ do: "look" }));
  if (mine !== latest) return;
  take(answer);
  // Whoever opens this window wants to be connected. Later, a service that has ended was
  // probably meant to.
  if (isFirst && trouble?.kind === "not_running") start();
  isFirst = false;
}

/// Tells the service to do something. `false` if it did not. One thing after the other.
async function act(command) {
  if (busy) return false;
  latest += 1;
  busy = true;
  message = null;
  draw();
  const answer = await post("/ask", JSON.stringify(command));
  latest += 1;
  busy = false;
  const refused = answer.reply?.refused;
  if (refused) message = { words: () => refusal(refused) };
  else if (!answer.reply) message = { words: () => say("not_done"), passing: true };
  take(answer);
  return message === null;
}

function refusal({ kind, text }) {
  const known = ["not_allowed", "bad_key", "bad_name", "no_space", "unknown_space", "not_understood"];
  return known.includes(kind) ? say(`refused_${kind}`) : say("refused_failed", text);
}

/// On macOS this waits until somebody has typed the password, or has refused to.
async function start() {
  starting = { step: "asking" };
  draw();
  const answer = await post("/start", say("password_prompt"));
  // It may have answered in the meantime.
  if (starting?.step !== "asking") return;
  starting = answer.trouble
    ? { step: "failed", kind: answer.trouble, text: answer.text }
    : { step: "waiting", since: Date.now() };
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

function draw() {
  languageButton.textContent = say("language");
  try {
    rememberFocus();
    update(main, h("main", { id: "main" }, screen()));
    // Buttons may be elsewhere now, and a click was meant for what was there before.
    const now = JSON.stringify([
      isFresh() || trouble?.kind, starting?.step, state?.phase, state?.joining?.phase,
      state?.spaces.map(({ id }) => id), adding,
    ]);
    if (shape !== undefined && now !== shape) settle();
    shape = now;
    keepFocus();
  } catch (error) {
    console.error(error);
    // An old state that looks like the present one would be worse than none.
    main.replaceChildren(card("bad", say("broken"), p(say("broken_help")), said(String(error), "details")));
  }
}

let settling;

/// For a moment, buttons do nothing and look pale. Whoever clicks twice, out of habit, has read
/// only what was there at the first click.
function settle() {
  document.body.classList.add("settling");
  clearTimeout(settling);
  settling = setTimeout(() => document.body.classList.remove("settling"), SETTLE);
}

document.addEventListener(
  "click",
  (event) => {
    // `detail` counts the clicks as this computer does, also if somebody has set it to be slow.
    // From the keyboard it is 0: that goes to what has the focus, wherever that is now.
    const isHasty = event.detail === 1 && document.body.classList.contains("settling");
    if (event.target.closest("button") && (isHasty || event.detail > 1)) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  },
  true,
);

/// What had the keyboard last. It loses it while it is switched off or hidden, and whoever works
/// without a mouse would have to begin at the top each time.
let focused = null;
function rememberFocus() {
  if (main.contains(document.activeElement)) focused = document.activeElement;
}
document.addEventListener("pointerdown", (event) => {
  if (!event.target.closest("button, input, textarea")) focused = null;
});

const isShown = (element) => element.getClientRects().length > 0;

function keepFocus() {
  if (!focused || document.activeElement !== document.body) return;
  if (!focused.isConnected) {
    // What it was for is done. A heading says what is there now, and does nothing on Enter.
    focused = [...main.querySelectorAll("h1, h2")].find(isShown);
  }
  if (focused && isShown(focused)) focused.focus({ preventScroll: true });
}

const p = (...text) => h("p", {}, ...text);
const help = (text) => h("p", { className: "help" }, text);
const heading = (tag, text, properties) => h(tag, { tabIndex: -1, ...properties }, text);
const buttons = (...children) => h("div", { className: "buttons" }, children);
const button = (text, onclick, className = "") =>
  h("button", { type: "button", className, disabled: busy, onclick }, text);
/// The words of the service, or of the system. They are in the language of whoever wrote them.
const said = (text, word = "service_says") =>
  text ? h("p", { className: "help said" }, say(word, text)) : null;
const alert = () =>
  message && h("p", { id: "message", className: "alert", role: "alert" }, message.words());

/// `tone` is the colour of the dot.
const card = (tone, title, ...children) =>
  h("section", { id: "state", className: `card ${tone}` }, heading("h1", title, { role: "status" }), children);

function screen() {
  const fresh = isFresh();
  // The form has a place for messages where people look, and may be far down.
  const hasForm = fresh && state.may_change && (adding || state.phase === "no_space");
  return [
    !hasForm && alert(),
    !fresh && h("div", { id: "without" }, troubleScreen()),
    // Hidden and not gone, so that half a key is still there when the service is back.
    state && h("div", { id: "with", hidden: !fresh }, stateScreen(state)),
  ];
}

/// One question before what a click cannot undo. The easy answer is "Cancel".
function ask({ title, text, more, answer, danger }, work) {
  const [head, first, second, no, yes] = question.querySelectorAll("h2, p, button");
  head.textContent = title;
  first.textContent = text;
  second.textContent = more;
  no.textContent = say("cancel");
  yes.textContent = answer;
  yes.className = danger ? "danger" : "";
  no.onclick = () => question.close();
  yes.onclick = () => {
    question.close();
    work();
  };
  question.showModal();
  // It may have opened right under the mouse.
  settle();
}

// ---------------------------------------------------------------- without the service

function troubleScreen() {
  const onItsWay = () => card("busy", say("starting"), p(say("starting_help")));
  switch (trouble?.kind) {
    case undefined:
      return card("busy", say("asking"), p(say("asking_help")));
    case "not_running":
      if (starting?.step === "asking" && MAC) {
        return card("busy", say("asking_password"), p(say("asking_password_help")));
      }
      if (starting?.kind === "not_installed") {
        const installer = MAC ? "MeshNet.pkg" : "MeshNet-Setup.exe";
        return card("bad", say("not_installed"), p(say("not_installed_help", installer)));
      }
      if (starting?.step === "asking" || Date.now() - starting?.since < PATIENCE) return onItsWay();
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
      return state || Date.now() - opened >= PATIENCE
        ? card("bad", say("silent"), p(say("silent_help")))
        : onItsWay();
    case "no_access":
      return card("bad", say("no_access"), p(say("no_access_help")));
    default:
      return card("bad", say("misfit"), p(say("misfit_help")), said(trouble.text, "details"));
  }
}

// ---------------------------------------------------------------- with the service

function stateScreen(state) {
  const { phase, joining, status, spaces, may_change: may } = state;
  return [
    phase !== "no_space" ? stateCard(state)
      : may ? h("section", { id: "join", className: "card" }, heading("h2", say("join_title")),
        help(say("join_help")), joinForm(state))
      : h("section", { id: "join", className: "card" }, help(say("no_right_to_join"))),
    joining && joiningCard(state),
    status && notesCard(status),
    status && devicesCard(status.peers),
    spaces.length > 0 && spacesCard(state),
    h("footer", { id: "footer" }, p(say("footer")), p(say("version", state.release))),
  ];
}

/// The admin gives a space its name. Before the first answer only its server is known, and if the
/// service cannot read its own list, not even that.
const nameOf = (space) => space?.name ?? space?.server.replace(/:443$/, "") ?? say("your_space");

function stateCard(state) {
  const { phase, why, space, status, device, may_change: may } = state;
  const tones = { connected: "good", connecting: "busy", waiting: "busy", paused: "off", cut_off: "warn" };
  const titles = ["waiting", "connected", "paused", "cut_off", "refused", "failed"];
  const title = phase === "connecting" ? say("connecting", nameOf(space))
    : say(titles.includes(phase) ? phase : "problem");
  return card(
    tones[phase] ?? "bad",
    title,
    phase === "failed" && !space
      ? [p(say("failed_files_help")), said(why)]
      : explanation(phase, nameOf(space), why, device),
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
    may && phase === "connected" && buttons(button(say("pause"), pause, "quiet")),
  );
}

/// Whoever works on this computer over remote desktop would lock themselves out.
function pause() {
  const words = {
    title: say("pause_ask"), text: say("pause_text"), more: say("pause_more"), answer: say("pause"),
  };
  ask(words, () => act({ do: "pause" }));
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

function joiningCard({ phase, joining, space, device, may_change: may }) {
  const title = { connecting: null, waiting: "waiting", refused: "refused", failed: "failed" };
  const word = joining.phase in title ? title[joining.phase] : "problem";
  return h(
    "section",
    { id: "joining", className: "card note" },
    heading("h2", say("joining", nameOf(joining.space))),
    word && p(h("strong", {}, say(word))),
    explanation(joining.phase, nameOf(joining.space), joining.why, device),
    space && help(say(phase === "connected" ? "joining_stays" : "joining_replaces", nameOf(space))),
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
    heading("h2", say("devices")),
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
  rememberFocus();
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
  return h("section", { id: "notes", className: "card note" }, heading("h2", say("notes")), notes);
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
        button(say("use"), () => use(one, space), "quiet"),
      may && button(say("remove"), () => remove(one, inUse), "quiet"),
    );
  };
  return h(
    "section",
    { id: "spaces", className: "card" },
    heading("h2", say("spaces")),
    help(say(may ? "spaces_help" : "look_only")),
    h("ul", {}, spaces.map(row)),
    may && phase !== "no_space" && (adding
      ? h("div", { id: "adding" }, heading("h2", say("join_another")),
        space && help(say("join_another_help", nameOf(space))), joinForm(state))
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
    const keys = isTooLong(key.value) ? [] : findKeys(key.value);
    const wish = name.value.trim().toLowerCase();
    const complain = (field, word) => {
      message = { words: () => say(word) };
      draw();
      field.focus();
    };
    if (isTooLong(key.value)) complain(key, "too_long");
    else if (keys.length > 1) complain(key, "several_keys");
    else if (keys.length === 0) complain(key, key.value.trim() ? "no_key" : "empty_key");
    else if (!wish) complain(name, "empty_name");
    else if (await act({ do: "join", key: keys[0], name: wish })) closeForm();
  };
  // A key is one line, although the field has more.
  const onkeydown = (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    event.currentTarget.form.requestSubmit();
  };
  const plain = { autocomplete: "off", spellcheck: false };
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
    isFresh() && alert(),
    buttons(
      h("button", { type: "submit", disabled: busy }, say("join")),
      adding && button(say("cancel"), closeForm, "quiet"),
    ),
  );
}

function use(space, current) {
  const work = () => act({ do: "use", space: space.id });
  // Nothing is in use, so nothing ends.
  if (!current) return work();
  const [next, old] = [nameOf(space), nameOf(current)];
  const words = {
    title: say("use_ask", next), text: say("use_text", next, old), more: say("use_more"),
    answer: say("use"),
  };
  ask(words, work);
}

function remove(space, inUse) {
  const words = {
    title: say("remove_ask", nameOf(space)), text: say(inUse ? "remove_in_use" : "remove_other"),
    more: say("remove_tell"), answer: say("remove"), danger: true,
  };
  ask(words, () => act({ do: "leave", space: space.id }));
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
document.addEventListener("visibilitychange", () => {
  // Whoever looks again, in a minute or tomorrow, must not take this for how things are then.
  if (document.hidden) {
    stateAt = 0;
    trouble = null;
  }
  draw();
  wake();
});

// An answer can take seconds, and what is on the screen gets old meanwhile.
setInterval(() => {
  if (!document.hidden && !isFresh()) draw();
}, TICK);

(async () => {
  draw();
  for (;;) {
    // Nobody looks at a window in the background, and a command brings its own answer.
    try {
      if (!document.hidden && !busy) await look();
    } catch (error) {
      // Whatever it was, the next look may go well.
      console.error(error);
    }
    await new Promise((resolve) => {
      wake = resolve;
      setTimeout(resolve, LOOK_EVERY);
    });
  }
})();
