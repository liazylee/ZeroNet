// The page at a public domain, behind a proxy with TLS: staying signed in, and a proxy that
// answers for a server that is away, or says that somebody asks too often. See README.md here.
//   node admin-page-domain.mjs <folder with the programs> [folder for screenshots]
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { X509Certificate, createHash } from "node:crypto";
import { ask, keyOf } from "./ask.mjs";
import { enter } from "./enter.mjs";

const [programs, shots] = process.argv.slice(2);
const exe = (name) => path.join(programs, name + (process.platform === "win32" ? ".exe" : ""));
const [CONTROL, PAGE, PROXY] = [19170, 19171, 19443];
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mn-domain-"));
const folder = path.join(dir, "control");
const until = async (what, check, seconds = 25) => {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    if (await check()) return;
    if (Date.now() > end) throw new Error(`never happened: ${what}`);
    await new Promise((r) => setTimeout(r, 100));
  }
};
let control;
const start = async () => {
  control = spawn(exe("meshnet-control"), ["run", folder], { stdio: ["ignore", "pipe", "inherit"] });
  let log = "";
  control.stdout.on("data", (data) => (log += data));
  await until("control runs", () => log.includes("admin's page"));
};

/// Like Cloudflare and nginx together. `decide` can answer in place of the server. It notes all
/// that somebody there could read.
let decide = () => null;
/// Whether the server's answer gets lost, after it has done what was asked.
let lose = () => false;
const read = [];
const proxy = () =>
  https.createServer(
    { key: fs.readFileSync(path.join(folder, "tls.key")), cert: fs.readFileSync(path.join(folder, "tls.crt")) },
    (request, reply) => {
      const chunks = [];
      request.on("data", (data) => chunks.push(data)).on("end", () => {
        const body = Buffer.concat(chunks);
        read.push(request.url, JSON.stringify(request.headers), body.toString());
        const status = decide(request);
        if (status) return reply.writeHead(status, { "content-type": "text/html" }).end("<h1>Not now</h1>");
        if (request.url.startsWith("/download/")) {
          return reply.writeHead(request.url.endsWith(".pkg") ? 404 : 200).end();
        }
        const real = http.request(
          { host: "127.0.0.1", port: PAGE, path: request.url, method: request.method, headers: request.headers },
          (answer) => {
            const all = [];
            answer.on("data", (data) => all.push(data)).on("end", () => {
              read.push(JSON.stringify(answer.headers), Buffer.concat(all).toString());
              if (lose(request)) return reply.writeHead(502).end("bad gateway");
              reply.writeHead(answer.statusCode, answer.headers).end(Buffer.concat(all));
            });
          },
        );
        real.on("error", () => reply.writeHead(502).end("bad gateway"));
        real.end(body);
      });
    },
  );

let browser, server;
try {
  let token = spawnSync(exe("meshnet-control"), ["init", folder, "home", "10.77.0.0/24"]).stdout.toString().trim();
  fs.writeFileSync(path.join(folder, "control.toml"), `listen = "127.0.0.1:${CONTROL}"
admin_listen = "127.0.0.1:${PAGE}"
lease_minutes = 60
join = { address = "mesh.example.org:${PROXY}", tls = "public-ca" }
`);
  await start();
  server = proxy();
  await new Promise((r) => server.listen(PROXY, "127.0.0.1", r));
  const api = (target) => ask(PAGE, token, `/v1/admin/${target}`);

  // The name exists only in this browser, and leads to this computer.
  browser = await chromium.launch({
    channel: "chrome",
    args: ["--host-resolver-rules=MAP mesh.example.org 127.0.0.1"],
  });
  const context = await browser.newContext({ locale: "en-US", ignoreHTTPSErrors: true });
  const open = async () => {
    const page = await context.newPage();
    await page.goto(`https://mesh.example.org:${PROXY}/`);
    return page;
  };
  const page = await open();
  const isIn = (page) => page.waitForSelector("h1:has-text('home')");
  const isOut = (page) => page.waitForSelector("input[type=password]");
  const problem = (page, text) => page.waitForSelector(`#trouble:has-text('${text}')`);
  const signIn = async (stay) => {
    await isOut(page);
    // After a reload the page asks for an account first.
    const other = page.locator("text=Sign in with the admin token");
    if (await other.count()) await other.click();
    await page.fill("input[type=password]", token);
    if (stay !== undefined) await page.locator("input[type=checkbox]").setChecked(stay);
    await page.click("button[type=submit]");
    await isIn(page);
  };

  await signIn(false);
  await page.reload();
  await isOut(page);
  assert.equal(await page.locator("input[type=checkbox]").isChecked(), false);
  console.log("ok: without the check mark, a reload forgets the key");

  await signIn(true);
  await page.reload();
  await isIn(page);
  const second = await open();
  await isIn(second);
  const stored = await page.evaluate(async () => {
    const opening = indexedDB.open("meshnet", 1);
    await new Promise((r) => (opening.onsuccess = r));
    const request = opening.result.transaction("keys").objectStore("keys").get("admin");
    await new Promise((r) => (request.onsuccess = r));
    opening.result.close();
    const { key, name } = request.result;
    const out = await Promise.any(["raw", "jwk"].map((form) => crypto.subtle.exportKey(form, key))).catch(() => null);
    return { name, extractable: key.extractable, out, others: Object.keys({ ...localStorage, ...sessionStorage }) };
  });
  assert.deepEqual(stored, { name: null, extractable: false, out: null, others: [] });
  // Before there were accounts, the browser kept the key alone.
  await page.evaluate(async () => {
    const opening = indexedDB.open("meshnet", 1);
    await new Promise((r) => (opening.onsuccess = r));
    const keys = opening.result.transaction("keys", "readwrite").objectStore("keys");
    const found = keys.get("admin");
    await new Promise((r) => (found.onsuccess = r));
    await new Promise((r) => (keys.put(found.result.key, "admin").onsuccess = r));
    opening.result.close();
  });
  await page.reload();
  await isIn(page);
  console.log("ok: with it, a reload and another tab are signed in, and no script can read the key");

  // The key of the space goes through the proxy too.
  await page.waitForSelector(".copyable code");
  const key = await page.locator(".copyable code").first().textContent();
  assert.match(key, new RegExp(`^mesh\\.example\\.org:${PROXY}/[\\w-]{71}$`));
  assert.equal(await page.locator("a[href='/download/MeshNet-Setup.exe']").count(), 1);
  assert.equal(await page.locator("a[href='/download/MeshNet.pkg']").count(), 0, "it is not there");
  const install = await page.locator(".copyable code").nth(1).textContent();
  assert.equal(install, `curl -fO https://mesh.example.org:${PROXY}/download/meshnet-linux-x64.tar.gz` +
    ` && tar xzf meshnet-linux-x64.tar.gz && sudo ./meshnet/install.sh ${key}`);
  if (shots) await page.screenshot({ path: path.join(shots, "10-domain.png"), fullPage: true });
  console.log("ok: only what is there can be downloaded, and the commands have the key");

  // Another admin replaces the key while this page is open.
  const shown = async () => (await page.locator(".copyable code").allTextContents()).join();
  const changes = async (from) => until("the page shows another key", async () => {
    const now = await shown();
    return now !== "" && !now.includes(from);
  }, 10);
  const { hidden } = await ask(PAGE, token, "/v1/admin/networks/home/key", "POST");
  assert.ok(hidden);
  await changes(key);
  // And here. The server does it, but the answer gets lost, and then the page hears nothing more.
  const before = await page.locator(".copyable code").first().textContent();
  lose = (request) => request.method === "POST" && request.url.endsWith("/key");
  decide = (request) => (request.method === "GET" && request.url.startsWith("/v1/") ? 502 : null);
  await page.click("summary:has-text('Settings of this space')");
  await page.waitForTimeout(1200);
  await page.locator("button", { hasText: "Replace the key" }).click();
  await page.waitForTimeout(1200);
  await page.locator("dialog button", { hasText: "Replace the key" }).click();
  await page.waitForSelector("#message:has-text('not clear what was done')");
  for (const end = Date.now() + 8000; Date.now() < end; await page.waitForTimeout(50)) {
    assert.ok(!(await shown()).includes(before), "nobody may copy a key that opens nothing any more");
  }
  [lose, decide] = [() => false, () => null];
  await changes(before);
  await page.click("summary:has-text('Settings of this space')");
  console.log("ok: a key that was replaced disappears, here and elsewhere, also if the answer gets lost");

  // The server starts anew, the proxy has another opinion, or Cloudflare looks for robots.
  for (const status of [502, 503, 403, 429, 200]) {
    decide = (request) => (request.url.startsWith("/v1/") ? status : null);
    await problem(page, status === 429 ? "Too many requests" : "No answer").catch((error) => {
      throw new Error(`${status}: ${error}`);
    });
    decide = () => null;
    await page.waitForFunction(() => document.getElementById("trouble").textContent === "", null, { timeout: 40000 });
    assert.equal(await page.locator("input[type=password]").count(), 0, `${status} signs nobody out`);
  }
  control.kill();
  await problem(page, "No answer");
  await start();
  await page.waitForFunction(() => document.getElementById("trouble").textContent === "");
  await page.reload();
  await isIn(page);
  console.log("ok: 502, 503, 403, 429, a false 200 and a restart sign nobody out");

  // A 401 without the right code could mean that the token is wrong. The browser keeps the key.
  decide = (request) => (request.url.startsWith("/v1/") ? 401 : null);
  await page.waitForSelector("text=was not sent");
  decide = () => null;
  await page.reload();
  await isIn(page);
  console.log("ok: after a false 401 the page asks for the token, and a reload finds the key again");

  // One click makes a rule for each pair in both directions, and the proxy has had enough.
  for (const n of [1, 2, 3, 4]) {
    const name = `d${n}`;
    const agent = spawnSync(exe("meshnet-agent"), ["keygen", path.join(dir, name)]);
    assert.equal(agent.status, 0);
  }
  // Past the proxy, whose certificate no device would believe.
  const certificate = new X509Certificate(fs.readFileSync(path.join(folder, "tls.crt")));
  const current = await page.locator(".copyable code").first().textContent();
  const direct = { host: "127.0.0.1", port: CONTROL, pins: [createHash("sha256").update(certificate.raw).digest()] };
  await page.click("summary:has-text('Settings of this space')");
  await page.waitForTimeout(1200);
  await page.locator("input[value=key]").check();
  await page.locator("button", { hasText: "Save" }).click();
  await until("the key opens", async () => (await api("status")).admission === "key");
  for (const n of [1, 2, 3, 4]) {
    assert.equal((await enter(current, path.join(dir, `d${n}`), `d${n}`, direct)).state, "approved");
  }
  await page.waitForSelector("strong:text-is('d4')");
  await page.waitForTimeout(1200);
  let posts = 0;
  decide = (request) => (request.method === "POST" && (posts += 1) % 4 === 0 ? 429 : null);
  const rules = page.locator("section form");
  await rules.locator("select").nth(0).selectOption({ label: "every member" });
  await rules.locator("select").nth(1).selectOption({ label: "every member" });
  await rules.locator("button", { hasText: "Allow" }).click();
  await until("all twelve rules are made", async () => (await api("rules")).rules.length === 12, 60);
  await page.waitForFunction(() => !document.querySelector("section form button").disabled);
  assert.ok(await page.isHidden("#message"), "nobody has to do the rest by hand");
  decide = () => null;
  console.log(`ok: 12 rules with one click, although the proxy refused ${Math.floor(posts / 4)} of ${posts} requests`);

  // Somebody has found an old key, and fills the list.
  const strangers = ["s1", "s2", "s3", "s4", "s5"];
  for (const name of strangers) {
    spawnSync(exe("meshnet-agent"), ["keygen", path.join(dir, name)]);
    assert.equal((await enter(key, path.join(dir, name), name, direct)).state, "pending");
  }
  await until("all of them are shown", async () => (await page.locator(".waiting .device").count()) === 5);
  await page.waitForTimeout(1200);
  posts = 0;
  decide = (request) => (request.method === "POST" && (posts += 1) % 3 === 0 ? 429 : null);
  await page.locator("button", { hasText: "Reject all" }).click();
  await page.waitForTimeout(1200);
  assert.equal((await api("devices?state=pending")).devices.length, 5, "first there is a question");
  await page.locator("dialog button", { hasText: "Reject all" }).click();
  await until("nobody waits", async () => (await api("devices?state=rejected")).devices.length === 5, 60);
  await page.waitForSelector(".waiting", { state: "detached" });
  decide = () => null;
  console.log("ok: five devices are rejected with one click, although the proxy refused every third request");

  // Another token on the server. Whoever types it is in again, and stays only if they want to.
  const old = token;
  token = spawnSync(exe("meshnet-control"), ["new-admin-token", folder]).stdout.toString().trim();
  await page.waitForSelector("text=was not sent");
  assert.ok(await page.locator("input[type=checkbox]").isChecked(), "as it was chosen before");
  await signIn(false);
  const stores = () => page.evaluate(async () => {
    const opening = indexedDB.open("meshnet", 1);
    await new Promise((r) => (opening.onsuccess = r));
    const request = opening.result.transaction("keys").objectStore("keys").count();
    await new Promise((r) => (request.onsuccess = r));
    opening.result.close();
    return request.result;
  });
  await until("the old key is gone from the store", async () => (await stores()) === 0);
  await page.reload();
  await isOut(page);
  await signIn(true);
  await page.reload();
  await isIn(page);
  await second.reload();
  await isIn(second);
  console.log("ok: a new token takes the place of the old key, or only removes it");

  await second.click("#leave");
  await isOut(second);
  await isOut(page);
  for (const one of [page, second]) {
    await one.reload();
    await isOut(one);
  }
  console.log("ok: signing out in one tab signs out in all, and the key is gone");

  const secrets = {
    "the first token": old,
    "the second one": token,
    "the hash of the first": keyOf(old).toString("hex"),
    "the hash of the second": keyOf(token).toString("hex"),
    "the space's first key": key,
    "its secret": key.split("/")[1].slice(44, 65),
    "the last one": current,
    "that secret": current.split("/")[1].slice(44, 65),
  };
  for (const [what, secret] of Object.entries(secrets)) {
    assert.ok(!read.join("\n").includes(secret), `the proxy has read ${what}`);
  }
  console.log(`ok: in ${read.length} things that the proxy read, there is no token and no key`);
} catch (error) {
  console.log("FAILED", error);
  process.exitCode = 1;
} finally {
  await browser?.close();
  server?.closeAllConnections();
  server?.close();
  control?.kill();
  await new Promise((r) => setTimeout(r, 500));
  fs.rmSync(dir, { recursive: true, force: true });
}
