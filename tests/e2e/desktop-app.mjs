// The window with the real service, server and relay: from the first start to a space with
// another device, into a second space while the first one stays, a pause, and out again.
// Only on Windows, whose web view can be driven from outside. See README.md here.
//   node desktop-app.mjs <folder with the programs> [folder for screenshots]
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";

const [programs, shots] = process.argv.slice(2);
const exe = (name) => path.join(programs, `${name}.exe`);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mn-app-"));
const children = [];
const run = (program, args, env = {}) => {
  const child = spawn(program, args, { stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, ...env } });
  child.log = "";
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (d) => (child.log += d));
  children.push(child);
  return child;
};
const until = async (what, check, seconds = 40) => {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    const result = await check().catch(() => null);
    if (result) return result;
    if (Date.now() > end) throw new Error(`never happened: ${what}`);
    await new Promise((r) => setTimeout(r, 100));
  }
};

const place = (name) => `\\\\.\\pipe\\mn-app-${process.pid}-${name}`;
const service = (name) =>
  run(exe("meshnet-agent"), ["service", path.join(dir, name), "--probe",
    "--socket", place(`${name}-status`), "--commands", place(`${name}-control`)]);
const meshnet = (name, ...args) =>
  spawnSync(exe("meshnet"), [...args, "--commands", place(`${name}-control`)], { encoding: "utf8" });

let browser;
let failed = true;
try {
  // ---------------------------------------------------------------- a server with two spaces
  const folder = path.join(dir, "control");
  const token = spawnSync(exe("meshnet-control"), ["init", folder, "home", "10.77.0.0/24"]).stdout.toString().trim();
  const tls = spawnSync(exe("meshnet-relay"), ["new-certificate", path.join(dir, "relay")]).stdout.toString().trim();
  const pairs = path.join(dir, "pairs");
  fs.writeFileSync(path.join(folder, "control.toml"), `listen = "127.0.0.1:19070"
admin_listen = "127.0.0.1:19071"
lease_minutes = 60
relay_pairs = '${pairs}'
stun_server = "127.0.0.1:19478"
relay = { address = "127.0.0.1:19080", name = "r", ${tls} }
`);
  const control = run(exe("meshnet-control"), ["run", folder]);
  await until("the server runs", async () => control.log.includes("admin's page"));
  run(exe("meshnet-relay"), ["--tls", path.join(dir, "relay"), "--listen", "127.0.0.1:19080",
    "--stun", "127.0.0.1:19478", "--name", "r", "--allow-from", pairs]);
  const admin = (method, page, body) =>
    new Promise((resolve, reject) => {
      const request = https.request({
        host: "127.0.0.1", port: 19070, path: `/v1/admin/networks${page}`, method, agent: false,
        rejectUnauthorized: false, // on this computer, a moment after we started it
        headers: { authorization: `Bearer ${token}` },
      }, (answer) => {
        let text = "";
        answer.on("data", (data) => (text += data)).on("end", () => {
          if (answer.statusCode >= 300) reject(new Error(`${method} ${page}: ${text}`));
          else resolve(text ? JSON.parse(text) : null);
        });
      });
      request.on("error", reject);
      request.end(body && JSON.stringify(body));
    });
  await admin("POST", "", { name: "lab", prefix: "10.78.0.0/24", admission: "key", members_may: ["ping"] });
  await admin("PATCH", "/home", { members_may: ["ping"] });
  const lab = (await admin("GET", "/lab/key")).key;
  const home = (await admin("GET", "/home/key")).key;

  // ---------------------------------------------------------------- another device
  service("laptop");
  await until("the laptop answers", async () => meshnet("laptop", "spaces").status !== 3);
  assert.equal(meshnet("laptop", "join", lab, "--name", "laptop").status, 0);

  // ---------------------------------------------------------------- the window, before its service
  // Off every screen, so that it is in nobody's way.
  const port = 19222;
  const app = run(exe("meshnet-app"), ["--commands", place("desk-control")],
    { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` });
  spawnSync("powershell.exe", ["-NoProfile", "-Command", `
    $move = Add-Type -PassThru -Name W -Namespace N -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr a, int x, int y, int cx, int cy, uint f);'
    $app = Get-Process -Id ${app.pid}
    while (-not $app.MainWindowHandle) { Start-Sleep -Milliseconds 20; $app.Refresh() }
    [void]$move::SetWindowPos($app.MainWindowHandle, 0, -8000, 0, 0, 0, 0x15)`]);
  browser = await until("the window can be driven", () => chromium.connectOverCDP(`http://127.0.0.1:${port}`));
  const page = await until("the page", async () => browser.contexts()[0].pages()[0]);
  const problems = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  page.on("console", (message) => message.type() === "error" && problems.push(message.text()));
  let number = 0;
  const shot = async (name) => {
    if (!shots) return;
    fs.mkdirSync(shots, { recursive: true });
    number += 1;
    await page.screenshot({ path: path.join(shots, `real-${number}-${name}.png`) });
  };
  const shows = (text, seconds = 40) => page.getByText(text).first().waitFor({ timeout: seconds * 1000 });
  // The page ignores buttons for a moment after something has moved.
  const press = async (name) => {
    await page.waitForTimeout(700);
    await page.getByRole("button", { name, exact: true }).last().click();
  };
  await page.getByRole("button", { name: /English|中文/ }).waitFor();
  if (await page.getByRole("button", { name: "English" }).count()) await press("English");
  await shows("Starting MeshNet");

  service("desk");
  await shows("Join a space");
  console.log("ok  the window finds the service as soon as it runs");

  // ---------------------------------------------------------------- the key is enough
  await page.locator("#key").fill(lab.slice(0, -1));
  await page.locator("#device_name").fill("desk");
  await press("Join");
  await shows("This is not a complete key");
  await page.locator("#key").fill(`meshnet join ${lab}`);
  await page.locator("#key").press("Enter");
  await shows("Connected");
  await shows("laptop");
  await shows(/^Online$/);
  await shows(/very fast/);
  const address = (await admin("GET", "/lab/devices")).devices.find(({ name }) => name === "desk").address;
  await shows(address);
  await shot("connected");
  console.log("ok  a key, and this computer reaches the other device");

  // ---------------------------------------------------------------- a second space, which must approve
  await press("Join another space");
  await page.locator("#key").fill(home);
  await press("Join");
  await shows("Next: ");
  const waiting = await until("the admin sees it", async () =>
    (await admin("GET", "/home/devices?state=pending")).devices[0]);
  await shows(waiting.fingerprint);
  await shows("Connected");
  await shows("stays in use");
  await shot("one-comes-next");
  assert.equal((await page.locator("#devices").innerText()).includes("laptop"), true);
  await press("Cancel");
  await page.locator("#joining").waitFor({ state: "detached" });
  assert.equal(await page.locator("#spaces li").count(), 2, "it is remembered");
  await press("Switch to it");
  await shows("Next: ");
  await admin("POST", `/home/devices/${waiting.id}/approve`, { fingerprint: waiting.fingerprint });
  await page.locator("#state dd", { hasText: "home" }).waitFor();
  await shot("in-the-second-space");
  console.log("ok  the old space stays until the new one lets this computer in");

  // ---------------------------------------------------------------- back, a pause, and out
  await press("Switch to it");
  await page.locator("#state dd", { hasText: "lab" }).waitFor();
  await press("Pause");
  await shows("Paused");
  await shot("paused");
  assert.equal(JSON.parse(meshnet("desk", "spaces", "--json").stdout).phase, "paused");
  await press("Resume");
  await shows("Connected");
  const desk = (await admin("GET", "/lab/devices")).devices.find(({ name }) => name === "desk");
  await admin("DELETE", `/lab/devices/${desk.id}`);
  await shows("The admin has not let this computer in");
  await shot("removed");
  console.log("ok  a pause, and a removal by the admin");
  for (const left of [1, 0]) {
    await press("Remove");
    await page.locator("dialog").getByRole("button", { name: "Remove" }).click();
    await until("it is gone", async () => (await page.locator("#spaces li").count()) === left);
  }
  await shows("Join a space");
  assert.deepEqual(JSON.parse(meshnet("desk", "spaces", "--json").stdout).spaces, []);
  assert.deepEqual(problems, []);
  // Closing the window leaves the service alone.
  spawnSync("powershell.exe", ["-NoProfile", "-Command", `[void](Get-Process -Id ${app.pid}).CloseMainWindow()`]);
  await until("the window is closed", async () => app.exitCode === 0);
  assert.notEqual(meshnet("desk", "spaces").status, 3);
  console.log("ok  both are removed, and the service goes on without the window");
  console.log("everything went as expected");
  failed = false;
} finally {
  if (failed) for (const child of children) console.error(`--- ${path.basename(child.spawnfile)}\n${child.log.slice(-1500)}`);
  await browser?.close().catch(() => {});
  for (const child of children) child.kill();
  await new Promise((r) => setTimeout(r, 500));
  if (!failed) fs.rmSync(dir, { recursive: true, force: true });
}
