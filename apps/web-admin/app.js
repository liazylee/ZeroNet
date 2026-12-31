// The admin's page. It keeps no state of its own: it asks the server every few seconds and
// draws what has changed. The interface is contracts/admin-api/README.md.
//
// Everything that comes from the server goes into the page as text, never as HTML.
import { changeLanguage, say } from "./words.js";

const ASK_EVERY = 3000;
// A managed agent asks every 5 seconds, others can take 25.
const ONLINE_SECONDS = 30;
// After a part of the page was drawn again, for the second half of a double click.
const SETTLE = 1000;

const main = document.getElementById("main");
const trouble = document.getElementById("trouble");
const message = document.getElementById("message");
const leaveButton = document.getElementById("leave");

// Made from the admin token, which is forgotten after that. It is only in the memory of this
// page: what a tab stores can be read by whoever has this address the next time.
let key = null;
// What the server's clock shows more than ours, in milliseconds.
let clockDifference = 0;
let refresh = async () => {};
// Counts the refreshes, so that a slow one does not overwrite a later one.
let latest = 0;

// ---------------------------------------------------------------- asking the server

class Refused extends Error {}
/// Whoever answered does not know the token that was typed here.
class NotOurs extends Error {}
/// Somebody signed out, or in again, while this was on its way.
class Outdated extends Error {}

const bytes = (text) => new TextEncoder().encode(text);
const hex = (data) =>
  Array.from(new Uint8Array(data), (byte) => byte.toString(16).padStart(2, "0")).join("");
const fromHex = (text) => Uint8Array.from(text.match(/../g) ?? [], (pair) => parseInt(pair, 16));
const sha256 = (data) => crypto.subtle.digest("SHA-256", data);

/// Not even this page can get it out again, only use it.
const makeKey = async (token) =>
  crypto.subtle.importKey("raw", await sha256(bytes(token)), { name: "HMAC", hash: "SHA-256" },
    false, ["sign", "verify"]);

async function ask(method, page, body) {
  const used = key;
  try {
    return await askWith(used, method, `/v1/admin/${page}`, body ? JSON.stringify(body) : "");
  } finally {
    // In place of whatever came out of it.
    if (used !== key) throw new Outdated();
  }
}

/// There is no TLS here, and another program can have this address, now or in a moment. So
/// the token is never sent. The request has a code that only somebody who knows the token can
/// calculate, and so must the answer.
async function askWith(key, method, target, body) {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const time = Date.now() + clockDifference;
    const nonce = hex(crypto.getRandomValues(new Uint8Array(16)));
    const request = ["MeshNet admin request v1", time, nonce, method, target,
      hex(await sha256(bytes(body)))].join("\n");
    const code = hex(await crypto.subtle.sign("HMAC", key, bytes(request)));
    const answer = await fetch(target, {
      method,
      headers: { authorization: `MeshNetPage ${time}.${nonce}.${code}` },
      body: body || undefined,
      cache: "no-store",
      redirect: "error",
    });
    const data = await answer.arrayBuffer();
    const said = ["MeshNet admin answer v1", nonce, answer.status, hex(await sha256(data))].join("\n");
    const proof = fromHex(answer.headers.get("meshnet-proof") ?? "");
    if (!(await crypto.subtle.verify("HMAC", key, proof, bytes(said)))) throw new NotOurs();
    if (answer.status === 204) return null;
    const document = JSON.parse(new TextDecoder().decode(data));
    if (answer.ok) return document;
    if (document.server_time === undefined) throw new Refused(document.message);
    // Our clock is wrong, or the server has just started. Sign again with its time.
    clockDifference = document.server_time - Date.now();
  }
  throw new Error("the server keeps refusing our time");
}

/// Runs what a button does. The button waits for it, and a refusal is shown.
async function act(button, work) {
  button.disabled = true;
  message.hidden = true;
  try {
    await work();
  } catch (error) {
    if (error instanceof Outdated) return;
    if (error instanceof NotOurs) return signIn(say("token_wrong"));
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

const table = (heads, rows) =>
  h(
    "div",
    { className: "scroll" },
    h(
      "table",
      {},
      h("thead", {}, h("tr", {}, heads.map((head) => h("th", {}, head)))),
      h("tbody", {}, rows.map((cells) => h("tr", {}, cells.map((cell) => h("td", {}, cell))))),
    ),
  );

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

function signIn(problem) {
  key = null;
  refresh = async () => {};
  leaveButton.hidden = true;
  message.hidden = true;
  trouble.textContent = "";
  const input = h("input", { type: "password", required: true, autocomplete: "off" });
  const box = h(
    "form",
    { className: "card narrow" },
    h("h1", {}, say("token_title")),
    field(say("token_title"), input, say("token_help")),
    problem && h("p", { className: "bad" }, problem),
    h("button", { type: "submit" }, say("sign_in")),
  );
  box.onsubmit = async (event) => {
    event.preventDefault();
    // Without the spaces that are often copied with it.
    key = await makeKey(input.value.trim());
    start();
  };
  main.replaceChildren(box);
  input.focus();
}

// ---------------------------------------------------------------- the page

// "+" is no name, so it stands for the page that makes a new one.
const chosen = () => location.hash.slice(1);

function start() {
  leaveButton.hidden = false;
  const [tabs, drawTabs] = part(({ names, current }) => [
    names.map((name) =>
      h("a", { href: `#${name}`, className: name === current ? "current" : "" }, name),
    ),
    h("a", { href: "#+", className: current === "+" ? "current" : "" }, `+ ${say("new_network")}`),
  ]);
  const body = h("div");
  main.replaceChildren(h("nav", { ariaLabel: say("networks") }, tabs), body);

  let shown; // which network's page is in `body`
  let update;
  refresh = async () => {
    const turn = ++latest;
    try {
      const { networks, left_out } = await ask("GET", "networks");
      const names = networks.map((network) => network.network);
      const current = chosen() === "+" || names.includes(chosen()) ? chosen() : names[0];
      let data;
      if (current !== "+") {
        const [{ devices }, { rules }] = await Promise.all([
          ask("GET", `networks/${current}/devices`),
          ask("GET", `networks/${current}/rules`),
        ]);
        const status = networks.find((network) => network.network === current);
        data = { status, devices, rules };
      }
      // Meanwhile somebody may have chosen another network, or signed out.
      if (turn !== latest) return;
      trouble.textContent = left_out.length > 0 ? say("left_out", left_out.join(" ")) : "";
      drawTabs({ names, current });
      if (shown !== current) {
        shown = current;
        const page = current === "+" ? newNetworkPage(networks) : networkPage(current);
        body.replaceChildren(page.element);
        update = page.update;
      }
      update(data);
    } catch (error) {
      if (turn !== latest || error instanceof Outdated) return;
      if (error instanceof NotOurs) signIn(say("token_wrong"));
      else trouble.textContent = say("offline");
    }
  };
  refresh();
}

function newNetworkPage(networks) {
  const name = h("input", {
    required: true, maxLength: 63, pattern: "[a-z0-9]([a-z0-9\\-]*[a-z0-9])?",
  });
  const prefix = h("input", { required: true, value: freePrefix(networks) });
  const element = form(
    async () => {
      const made = await ask("POST", "networks", { name: name.value, prefix: prefix.value.trim() });
      location.hash = made.network;
    },
    h("h1", {}, say("new_network")),
    field(say("name"), name, say("name_help")),
    field(say("prefix"), prefix, say("prefix_help")),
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
  const [title, drawTitle] = part(({ prefix, ahead }) => [
    h("h1", {}, network, " ", h("small", {}, prefix)),
    ahead && h("p", { className: "bad" }, say("went_back")),
  ].filter(Boolean));
  const [waiting, drawWaiting] = part((devices) => waitingCard(page, devices));
  const [former, drawFormer] = part((devices) => formerMembers(page, devices));
  const [members, drawMembers] = part((devices) => membersTable(page, devices));
  const [rules, drawRules] = part((data) => rulesTable(page, data));
  const [adding, updateForm] = ruleForm(page);
  const [joining, drawJoining] = part(addDevice);
  const element = h(
    "div",
    {},
    title,
    waiting,
    h("section", { className: "card" }, h("h2", {}, say("devices")), members, joining, former),
    h(
      "section",
      { className: "card" },
      h("h2", {}, say("rules")),
      h("p", { className: "help" }, say("rules_help")),
      rules,
      adding,
    ),
    logCard(page),
  );
  return {
    element,
    update({ status, devices, rules }) {
      const approved = devices.filter((device) => device.state === "approved");
      const names = approved.map(({ id, name }) => ({ id, name }));
      const inState = (...states) =>
        devices
          .filter((device) => states.includes(device.state))
          .map(({ id, name, fingerprint, state }) => ({ id, name, fingerprint, state }));
      drawTitle({ prefix: status.prefix, ahead: status.devices_ahead.length > 0 });
      drawWaiting(inState("pending"));
      drawFormer(inState("rejected", "removed"));
      // The number of seconds changes all the time, what we say about it does not.
      drawMembers(approved.map(({ id, name, address, fingerprint, seconds_since_asked }) => ({
        id, name, address, fingerprint, contact: contact(seconds_since_asked),
      })));
      drawJoining({ line: status.join, open: approved.length === 0 });
      drawRules({ rules, names });
      updateForm(names);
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

function waitingCard(page, devices) {
  if (devices.length === 0) return [];
  return h(
    "section",
    { className: "card waiting" },
    h("h2", {}, say("waiting")),
    h("p", { className: "help" }, say("waiting_help")),
    candidates(page, devices),
  );
}

/// The admin can change their mind.
function formerMembers(page, devices) {
  if (devices.length === 0) return [];
  return h(
    "details",
    {},
    h("summary", {}, say("former")),
    h("p", { className: "help" }, say("former_help")),
    candidates(page, devices),
  );
}

function candidates(page, devices) {
  const key = (device) => page(device.fingerprint);
  const card = (device) => {
    const box = h("input", { type: "checkbox", checked: !withoutPing.has(key(device)) });
    box.onchange = () => withoutPing[box.checked ? "delete" : "add"](key(device));
    const approve = async () => {
      // The server compares it, so this is the device that was on the screen.
      await ask("POST", page(`devices/${device.id}/approve`), { fingerprint: device.fingerprint });
      if (box.checked) {
        const others = (await ask("GET", page("devices?state=approved"))).devices;
        await allow(page, [device.id], others.map((other) => other.id), "ping", true);
      }
    };
    return h(
      "div",
      { className: "device" },
      h("strong", {}, device.name),
      h("code", { className: "fingerprint" }, device.fingerprint),
      h("label", { className: "check" }, box, say("with_ping")),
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

function membersTable(page, devices) {
  if (devices.length === 0) return h("p", {}, say("no_devices"));
  const rename = async (device) => {
    const name = prompt(say("rename_ask", device.name), device.name);
    if (name && name !== device.name) {
      await ask("PATCH", page(`devices/${device.id}`), { name });
    }
  };
  const remove = async (device) => {
    if (confirm(say("remove_ask", device.name))) await ask("DELETE", page(`devices/${device.id}`));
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

function addDevice({ line, open }) {
  const systems = {
    Windows: [`.\\install.ps1 -Join '${line}'`, `.\\meshnet-agent.exe connect node '${line}' my-windows`],
    Linux: [`sudo ./install.sh '${line}'`, `sudo ./meshnet-agent connect node '${line}' my-linux`],
    macOS: [`sudo ./install.sh '${line}'`, `sudo ./meshnet-agent connect node '${line}' my-mac`],
  };
  // With the same name, only one is open at a time.
  const system = ([name, [install, run]]) =>
    h(
      "details",
      { className: "system", name: "system" },
      h("summary", {}, name, name === "Windows" ? h("small", {}, ` ${say("as_admin")}`) : null),
      h("span", {}, say("install")),
      copyable(install),
      h("span", {}, say("try_it")),
      copyable(run),
    );
  const [, address] = line.match(/^https?:\/\/([^#]*)/);
  const isLocal = /^(127\.|localhost|\[::1\]|<)/.test(address);
  return h(
    "details",
    { open },
    h("summary", {}, say("add_device")),
    isLocal ? h("p", { className: "bad" }, say("no_public_join", address)) : null,
    h("p", { className: "help" }, say("add_help")),
    Object.entries(systems).map(system),
    h("h3", {}, say("join_line")),
    h("p", { className: "help" }, say("join_help")),
    copyable(line),
  );
}

function rulesTable(page, { rules, names }) {
  if (rules.length === 0) return h("p", {}, say("no_rules"));
  const name = (id) => names.find((device) => device.id === id)?.name ?? `#${id}`;
  const place = (to) =>
    typeof to === "object" ? say("behind", to.prefix, name(to.gateway)) : name(to);
  const row = (rule) => [
    name(rule.source),
    place(rule.destination),
    h("code", {}, rule.service),
    button(say("remove"), () => ask("DELETE", page(`rules/${rule.id}`)), "quiet"),
  ];
  return table([say("from"), say("to"), say("service"), ""], rules.map(row));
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

// ---------------------------------------------------------------- beginning

const languageButton = document.getElementById("language");
function drawHeader() {
  languageButton.textContent = say("language");
  leaveButton.textContent = say("leave");
}
languageButton.onclick = () => {
  changeLanguage();
  drawHeader();
  // Loading the page anew would forget the key.
  if (key) start();
  else signIn();
};
leaveButton.onclick = () => signIn();
window.onhashchange = () => {
  message.hidden = true;
  refresh();
};

drawHeader();
signIn();

(async () => {
  for (;;) {
    await new Promise((wake) => setTimeout(wake, ASK_EVERY));
    // Nobody looks at a page in the background.
    if (!document.hidden) await refresh();
  }
})();
