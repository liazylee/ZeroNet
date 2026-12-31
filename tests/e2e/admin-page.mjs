// From a new network to two devices that ping each other, in Chrome, with the real programs.
// See README.md here.
//   node admin-page.mjs <folder with the programs> [folder for screenshots]
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";

const [programs, shots] = process.argv.slice(2);
const exe = (name) => path.join(programs, name + (process.platform === "win32" ? ".exe" : ""));
const relayProgram = exe("meshnet-relay");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mn-page-"));
const children = [];
const run = (program, args) => {
  const child = spawn(program, args, { stdio: ["ignore", "pipe", "pipe"] });
  child.log = "";
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (d) => (child.log += d));
  children.push(child);
  return child;
};
const until = async (what, check, seconds = 25) => {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    const result = await check();
    if (result) return result;
    if (Date.now() > end) throw new Error(`never happened: ${what}`);
    await new Promise((r) => setTimeout(r, 100));
  }
};
let browser;
try {
  const folder = path.join(dir, "control");
  const made = spawnSync(exe("meshnet-control"), ["init", folder, "home", "10.77.0.0/24"]);
  const token = made.stdout.toString().trim();
  const tls = spawnSync(relayProgram, ["new-certificate", path.join(dir, "relay")]).stdout.toString().trim();
  const pairs = path.join(dir, "pairs");
  fs.writeFileSync(path.join(folder, "control.toml"), `listen = "127.0.0.1:18070"
admin_listen = "127.0.0.1:18071"
lease_minutes = 60
relay_pairs = '${pairs}'
stun_server = "127.0.0.1:18478"
relay = { address = "127.0.0.1:18080", name = "r", ${tls} }
`);
  const control = run(exe("meshnet-control"), ["run", folder]);
  await until("control runs", () => control.log.includes("admin's page"));
  run(relayProgram, ["--tls", path.join(dir, "relay"), "--listen", "127.0.0.1:18080", "--stun", "127.0.0.1:18478", "--name", "r", "--allow-from", pairs]);

  browser = await chromium.launch({ channel: "chrome" });
  const context = await browser.newContext({ locale: "zh-CN", viewport: { width: 1040, height: 1300 } });
  const page = await context.newPage();
  const problems = [];
  page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
  page.on("pageerror", (e) => problems.push(String(e)));
  // The page ignores buttons for a second after something has moved.
  const tap = async (locator) => { await page.waitForTimeout(1100); await locator.click(); };
  const click = page.click.bind(page);
  page.click = async (...args) => { await page.waitForTimeout(1100); return click(...args); };
  page.on("dialog", (d) => d.accept(d.type() === "prompt" ? "desk-2" : undefined));
  const shot = (name) => shots && page.screenshot({ path: path.join(shots, `${name}.png`), fullPage: true });

  await page.goto("http://localhost:18071/");
  await page.fill("input[type=password]", "meshnet-admin-wrong");
  await page.click("button[type=submit]");
  await page.waitForSelector("text=令牌没有发出");
  await shot("1-sign-in");
  await page.fill("input[type=password]", token);
  await page.click("button[type=submit]");
  await page.waitForSelector("h1:has-text('home')");
  await page.click("text=新建网络");
  await page.fill("form input >> nth=0", "home");
  await page.click("button:has-text('创建')");
  await page.waitForSelector("#message:has-text('already')");
  await page.fill("form input >> nth=0", "lab");
  await page.fill("form input >> nth=1", "10.99.7.0/24");
  await shot("2-new-network");
  await page.click("button:has-text('创建')");
  await page.waitForSelector("h1:has-text('lab')");
  assert.equal(await page.isHidden("#message"), true, "the old problem should be gone");
  assert.deepEqual(await page.locator("nav a").allTextContents(), ["home", "lab", "+ 新建网络"]);
  const line = (await page.locator("section code").last().textContent()).trim();
  assert.match(line, /^https:\/\/127\.0\.0\.1:18070#[0-9a-f]{64},sha256:[0-9a-f]{64}$/);
  await shot("3-empty");

  const agents = ["laptop", "desk"].map((name) =>
    run(exe("meshnet-agent"), ["connect", path.join(dir, name), line, name, "--probe"]));
  await until("both wait", async () => (await page.locator(".waiting .device").count()) === 2);
  await shot("4-waiting");
  for (const [i, agent] of agents.entries()) {
    const name = ["laptop", "desk"][i];
    const shown = agent.log.match(/fingerprint: (\S+)/)[1];
    const card = page.locator(".device", { hasText: name });
    assert.equal(await card.locator(".fingerprint").textContent(), shown);
    await tap(card.locator("button", { hasText: "批准" }));
    await until(`${name} is approved`, async () => (await page.locator(".waiting .device").count()) === 1 - i);
  }
  const began = Date.now();
  await until("pings both ways", () => agents.every((a) => a.log.includes("ping reply from")), 40);
  console.log(`ping replies on both ${((Date.now() - began) / 1000).toFixed(1)} s after the last approval`);
  await until("both online", async () => (await page.locator(".good").count()) === 2);

  // A rule by hand, and away again.
  const rules = page.locator("section", { hasText: "访问规则" });
  await rules.locator("select").nth(0).selectOption({ label: "laptop" });
  await rules.locator("select").nth(1).selectOption({ label: "desk" });
  await rules.locator("select").nth(2).selectOption("tcp");
  await rules.locator("form input").first().fill("22");
  await tap(rules.locator("button", { hasText: "允许" }));
  await page.waitForSelector("td code:text-is('tcp/22')");
  await page.click("summary:has-text('日志')");
  await page.waitForSelector("text=rule added");
  await shot("5-connected");
  await tap(page.locator("tr", { hasText: "tcp/22" }).locator("button"));
  await until("the rule is gone", async () => (await page.locator("td code:text-is('tcp/22')").count()) === 0);
  await tap(page.locator("tr", { hasText: "desk" }).first().locator("button", { hasText: "改名" }));
  await page.waitForSelector("strong:text-is('desk-2')");
  await tap(page.locator("tr", { hasText: "desk-2" }).first().locator("button", { hasText: "移除" }));
  await until("the removed agent ends", () => agents[1].exitCode !== null, 15);
  assert.match(agents[1].log, /403 Forbidden \(removed\)/);
  await until("the relay's list is empty", () => fs.readFileSync(pairs, "utf8") === "");

  // The server goes away and comes back.
  control.kill();
  await page.waitForSelector("#trouble:has-text('没有响应')");
  const again = run(exe("meshnet-control"), ["run", folder]);
  await until("control runs again", () => again.log.includes("admin's page"));
  await until("the page recovers", async () => (await page.textContent("#trouble")) === "");
  await page.click("#language");
  await page.waitForSelector("text=Who may do what");
  assert.ok(await page.locator("h1:has-text('lab')").count(), "still in the same network");
  await page.emulateMedia({ colorScheme: "dark" });
  await page.setViewportSize({ width: 400, height: 900 });
  await shot("6-dark-narrow");
  await page.click("#leave");
  await page.waitForSelector("text=Sign in");
  assert.equal(await page.evaluate(() => sessionStorage.length), 0);
  // The browser itself reports each refused request, and the time without a server.
  const real = problems.filter((p) => !/Failed to load resource/.test(p));
  assert.deepEqual(real, []);
  console.log("everything went as expected");
} catch (error) {
  console.log("FAILED", error);
  for (const c of children) console.log("----", c.spawnargs[1], c.exitCode, "\n" + c.log.slice(-1200));
  process.exitCode = 1;
} finally {
  await browser?.close();
  for (const child of children) if (child.exitCode === null) child.kill();
  await new Promise((r) => setTimeout(r, 500));
  fs.rmSync(dir, { recursive: true, force: true });
}
