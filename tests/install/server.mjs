// Everything around the computer that is being tried: a control server with two spaces, a relay,
// and other devices. All of it runs on the same computer, and none of it changes anything there.
//   node server.mjs <folder with the programs> <new folder for its keys> <folder for logs>
//
// It takes the trials' questions at http://127.0.0.1:19072, without any protection:
//   GET  /spaces               how to join: { home, lab }. "home" has to approve, for "lab" the
//                              key is enough
//   *    /<space>/...          the same page of the admin's contract, with the token
//   POST /visit/<name>/<port>  a member of "lab" without scruples pings that device and opens a
//                              connection to that port. See apps/agent/examples/visitor.rs
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import path from "node:path";

const [programs, folder, logs] = process.argv.slice(2);
const exe = (name) => path.resolve(programs, process.platform === "win32" ? `${name}.exe` : name);
const inside = (...names) => path.resolve(folder, ...names);
for (const one of [folder, logs]) fs.mkdirSync(one, { recursive: true });

const children = [];
const run = (name, program, ...words) => {
  const log = fs.openSync(path.join(logs, `${name}.log`), "a");
  const child = spawn(exe(program), words, { stdio: ["ignore", log, log] });
  child.on("exit", (code) => console.log(`${name} has ended: ${code}`));
  children.push(child);
};
const ask = (program, ...words) => {
  const { stdout, stderr, status } = spawnSync(exe(program), words, { encoding: "utf8" });
  if (status !== 0) throw new Error(`${program} ${words[0]}: ${status} ${stdout} ${stderr}`);
  return stdout.trim();
};
const until = async (what, check) => {
  for (let i = 0; i < 300; i++) {
    const result = await check().catch(() => null);
    if (result) return result;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`never happened: ${what}`);
};

const token = ask("meshnet-control", "init", inside("control"), "home", "10.77.0.0/24");
const relay = `{ address = "127.0.0.1:19080", name = "r", ${ask("meshnet-relay", "new-certificate", inside("relay"))} }`;
fs.writeFileSync(inside("control", "control.toml"), `listen = "127.0.0.1:19070"
lease_minutes = 60
relay_pairs = '${inside("pairs")}'
stun_server = "127.0.0.1:19478"
relay = ${relay}
`);
run("control", "meshnet-control", "run", inside("control"));
run("relay", "meshnet-relay", "--tls", inside("relay"), "--listen", "127.0.0.1:19080",
  "--stun", "127.0.0.1:19478", "--name", "r", "--allow-from", inside("pairs"));

/// Resolves to the status and the text of the answer.
const admin = (method, page, body) =>
  new Promise((resolve, reject) => {
    const request = https.request({
      host: "127.0.0.1", port: 19070, path: `/v1/admin/networks${page}`, method, agent: false,
      rejectUnauthorized: false, // on this computer, a moment after we started it
      headers: { authorization: `Bearer ${token}` },
    }, (answer) => {
      let text = "";
      answer.on("data", (data) => (text += data)).on("end", () => resolve([answer.statusCode, text]));
    });
    request.on("error", reject);
    request.end(body);
  });
const good = async (...question) => {
  const [status, text] = await admin(...question);
  if (status >= 300) throw new Error(`${question[0]} ${question[1]}: ${text}`);
  return text && JSON.parse(text);
};

await until("the server answers", () => good("GET", ""));
await good("PATCH", "/home", JSON.stringify({ members_may: ["ping"] }));
await good("POST", "", JSON.stringify({ name: "lab", prefix: "10.78.0.0/24", admission: "key", members_may: ["ping"] }));
const home = (await good("GET", "/home/status")).join;
const lab = (await good("GET", "/lab/key")).key;

// Each space has a laptop, which answers pings.
run("laptop-home", "meshnet-agent", "connect", inside("laptop-home"), home, "laptop", "--probe");
run("laptop-lab", "meshnet-agent", "connect", inside("laptop-lab"), lab, "laptop", "--probe");
const [laptop] = await until("the laptop asks to join", async () => {
  const { devices } = await good("GET", "/home/devices?state=pending");
  return devices.length > 0 && devices;
});
await good("POST", `/home/devices/${laptop.id}/approve`, JSON.stringify({ fingerprint: laptop.fingerprint }));
ask("meshnet-agent", "keygen", inside("visitor"));
ask("meshnet-agent", "join", inside("visitor"), lab, "visitor");

async function visit(name, port) {
  const { devices } = await good("GET", "/lab/devices?state=approved");
  const [own, peer] = ["visitor", name].map((wanted) => devices.find((device) => device.name === wanted));
  if (!peer) throw new Error(`there is no ${name}`);
  const everything = ["ping", "tcp", "udp"].flatMap((service) => [["visitor", name], [name, "visitor"]]
    .map(([source, destination]) => `[[rules]]\nsource = "${source}"\ndestination = "${destination}"\nservice = "${service}"`));
  fs.writeFileSync(inside("visitor", "visitor.toml"), `[device]
name = "visitor"
id = ${own.id}
address = "${own.address}"
network = "10.78.0.0/24"
tunnel_key_file = "tunnel.key"
path_key_file = "path.key"
[connection]
relay = ${relay}
[[peers]]
name = "${name}"
id = ${peer.id}
address = "${peer.address}"
tunnel_key = "${peer.tunnel_key}"
path_id = "${peer.path_id}"
${everything.join("\n")}
`);
  const visitor = spawn(exe("examples/visitor"), [inside("visitor", "visitor.toml"), peer.address, port]);
  const [found, said] = ["", ""].map((text) => ({ text }));
  visitor.stdout.on("data", (data) => (found.text += data));
  visitor.stderr.on("data", (data) => (said.text += data));
  await new Promise((resolve, reject) => visitor.on("close", resolve).on("error", reject));
  fs.appendFileSync(path.join(logs, "visitor.log"), `--- ${name} ${port}: ${found.text}${said.text}`);
  if (!found.text) throw new Error(said.text);
  return found.text;
}

http.createServer((request, response) => {
  let body = "";
  request.on("data", (data) => (body += data)).on("end", async () => {
    const answer = (status, text) => response.writeHead(status, { "content-type": "application/json" }).end(text);
    try {
      const [, first, name, port] = request.url.split("/");
      if (first === "spaces") answer(200, JSON.stringify({ home, lab }));
      else if (first === "visit") answer(200, await visit(name, port));
      else answer(...await admin(request.method, request.url, body));
    } catch (error) {
      answer(500, JSON.stringify({ error: String(error) }));
    }
  });
}).listen(19072, "127.0.0.1", () => console.log("ready"));

for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => process.exit());
process.on("exit", () => children.forEach((child) => child.kill()));
