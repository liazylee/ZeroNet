// From a new space to three devices that ping each other, and back to nothing, in Chrome, with
// the real programs. See README.md here.
//   node admin-page.mjs <folder with the programs> [folder for screenshots]
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { ask } from "./ask.mjs";
import { enter } from "./enter.mjs";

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
  await page.waitForSelector("input[type=password]");
  assert.equal(await page.locator("input[type=checkbox]").count(), 0, "staying signed in is not offered at localhost");
  await page.click("text=用管理令牌登录");
  await page.fill("input[type=password]", "meshnet-admin-wrong");
  await page.click("button[type=submit]");
  await page.waitForSelector("text=令牌没有发出");
  await shot("1-sign-in");
  await page.fill("input[type=password]", token);
  await page.click("button[type=submit]");
  await page.waitForSelector("h1:has-text('home')");
  await page.click("text=新建空间");
  // What everybody tries first. The page explains it beside the field, before anything is sent.
  await page.fill("form input >> nth=0", "我的家");
  const hint = page.locator("form label small.bad");
  assert.match(await hint.textContent(), /我的家.*不能用.*a-z.*0-9.*-/);
  await page.click("button:has-text('创建')");
  assert.ok((await hint.isVisible()) && (await page.isHidden("#message")));
  await shot("2-wrong-name");
  // The server's own refusals are in Chinese too.
  await page.fill("form input >> nth=0", "home");
  assert.equal(await hint.count(), 0);
  await page.click("button:has-text('创建')");
  await page.waitForSelector("#message:has-text('这个名称已经在用')");
  await page.fill("form input >> nth=0", "lab");
  // What a beginner should have is chosen already, and what nobody needs is out of the way.
  assert.deepEqual(await page.locator("input:checked").evaluateAll((all) => all.map((e) => e.value)), ["key", "ping"]);
  await page.click("summary:has-text('高级')");
  await page.fill("details input", "8.8.8.0/24");
  await page.click("button:has-text('创建')");
  await page.waitForSelector("#message:has-text('这个网段不能用')");
  // In a low window it lies over the button, which can be scrolled out from under it.
  const usual = page.viewportSize();
  await page.setViewportSize({ width: 1280, height: 650 });
  const there = await page.evaluate(() => {
    scrollTo(0, document.body.scrollHeight);
    const { x, y, width, height } = document.querySelector("form button[type=submit]").getBoundingClientRect();
    return document.elementFromPoint(x + width / 2, y + height - 2).textContent;
  });
  assert.equal(there, "创建");
  await page.setViewportSize(usual);
  await page.fill("details input", "10.99.7.0/24");
  await shot("2-new-space");
  await page.click("button:has-text('创建')");
  await page.waitForSelector("h1:has-text('lab')");
  assert.equal(await page.isHidden("#message"), true, "the old problem should be gone");
  assert.deepEqual(await page.locator("nav a").allTextContents(), ["home", "lab", "+ 新建空间", "账号管理"]);
  // The key is there at once, without another click.
  const shownKey = () => page.locator(".copyable code").first().textContent();
  await page.waitForSelector(".copyable code");
  const key = await shownKey();
  assert.match(key, /^127\.0\.0\.1:18070\/[\w-]+$/);
  for (const command of await page.locator(".copyable code").allTextContents()) assert.ok(command.endsWith(key));
  await shot("3-empty");
  const api = (rest) => ask(18071, token, `/v1/admin/networks/lab/${rest}`);
  const { join: line } = await api("status");

  // Two have the key. Nobody is at the page to approve them.
  const node = (name) => path.join(dir, name);
  const connect = (name) => run(exe("meshnet-agent"), ["connect", node(name), line, name, "--probe"]);
  const makeKeys = (name) => assert.equal(spawnSync(exe("meshnet-agent"), ["keygen", node(name)]).status, 0);
  for (const name of ["laptop", "desk"]) {
    makeKeys(name);
    assert.equal((await enter(key, node(name), name)).state, "approved");
  }
  const agents = ["laptop", "desk"].map(connect);
  const began = Date.now();
  await until("pings both ways", () => agents.every((a) => a.log.includes("ping reply from")), 40);
  console.log(`ping replies on both ${((Date.now() - began) / 1000).toFixed(1)} s after they started, without an approval`);
  await until("both online", async () => (await page.locator(".good").count()) === 2);

  // The third one has only the line without the secret, so it waits.
  const third = connect("phone");
  await until("it waits", async () => (await page.locator(".waiting .device").count()) === 1);
  await shot("4-waiting");
  const card = page.locator(".device", { hasText: "phone" });
  assert.equal(await card.locator(".fingerprint").textContent(), third.log.match(/fingerprint: (\S+)/)[1]);
  assert.equal(await card.locator("input").count(), 0, "all may ping anyway, so nobody is asked");
  await page.waitForSelector(".waiting:has-text('没有出示有效的密钥')"); // or one would wonder why it waits
  await tap(card.locator("button", { hasText: "批准" }));
  await until("it pings", () => third.log.includes("ping reply from"), 40);
  assert.deepEqual((await api("rules")).rules, [], "that is a setting, and no rule");
  await until("the relay knows three pairs", () => fs.readFileSync(pairs, "utf8").split("\n").length === 4);

  // A rule by hand, and away again.
  const rules = page.locator("section", { hasText: "访问规则" });
  await rules.locator("text=所有成员可以互相 ping").waitFor();
  await rules.locator("select").nth(0).selectOption({ label: "laptop" });
  await rules.locator("select").nth(1).selectOption({ label: "desk" });
  await rules.locator("select").nth(2).selectOption("tcp");
  await rules.locator("form input").first().fill("22");
  await tap(rules.locator("button", { hasText: "允许" }));
  await page.waitForSelector("td code:text-is('tcp/22')");
  await page.click("summary:has-text('日志')");
  await page.waitForSelector("text=device entered with the key");
  await shot("5-connected");
  await tap(page.locator("tr", { hasText: "tcp/22" }).locator("button"));
  await until("the rule is gone", async () => (await page.locator("td code:text-is('tcp/22')").count()) === 0);
  await tap(page.locator("tr", { hasText: "desk" }).first().locator("button", { hasText: "改名" }));
  await page.waitForSelector("strong:text-is('desk-2')");

  // Somebody is not trusted any more: out, and the key with it.
  const removeButton = (name) => page.locator("tr", { hasText: name }).first().locator("button", { hasText: "移除" });
  await tap(removeButton("desk-2"));
  await page.waitForSelector("dialog:has-text('移除 desk-2')");
  await tap(page.locator("dialog button", { hasText: "取消" }));
  assert.equal((await api("devices?state=approved")).devices.length, 3, "cancelled is cancelled");
  await tap(removeButton("desk-2"));
  await page.locator("dialog input").check();
  await shot("6-remove");
  await tap(page.locator("dialog button", { hasText: "移除" }));
  await until("the removed agent ends", () => agents[1].exitCode !== null, 15);
  assert.match(agents[1].log, /403 Forbidden \(removed\)/);
  await until("one pair is left", () => fs.readFileSync(pairs, "utf8").split("\n").length === 2);
  await until("the page shows the new key", async () => (await shownKey()) !== key);
  const fresh = await shownKey();
  assert.equal((await enter(key, node("desk"), "desk")).state, "removed");
  makeKeys("again");
  assert.equal((await enter(key, node("again"), "again")).state, "pending", "the old key lets nobody in");
  makeKeys("friend");
  assert.equal((await enter(fresh, node("friend"), "friend")).state, "approved");
  // When it appears, things move, and the page ignores buttons for a second.
  await page.waitForSelector("strong:text-is('friend')");

  // The settings, and the end of the space.
  await page.click("summary:has-text('空间设置')");
  const settings = page.locator("details", { hasText: "空间设置" });
  await settings.locator("input[value=approval]").check();
  await settings.locator("input[value=nothing]").check();
  await tap(settings.locator("button", { hasText: "保存" }));
  await until("the settings are changed", async () => {
    const { admission, members_may } = await api("status");
    return admission === "approval" && members_may.length === 0;
  });
  await page.waitForSelector("text=有它就能申请");
  await until("the relay knows nobody", () => fs.readFileSync(pairs, "utf8") === "");
  await shot("7-settings");
  const deleting = settings.locator("button", { hasText: "删除空间" });
  assert.ok(await deleting.isDisabled(), "there are members");
  for (const name of ["laptop", "phone", "friend"]) {
    await tap(removeButton(name));
    assert.equal(await page.locator("dialog input").count(), 0, "with an approval, the key opens nothing");
    await tap(page.locator("dialog button", { hasText: "移除" }));
    await until(`${name} is gone`, async () => (await removeButton(name).count()) === 0);
  }
  await tap(deleting);
  await tap(page.locator("dialog button", { hasText: "删除空间" }));
  await page.waitForSelector("h1:has-text('home')");
  assert.deepEqual(await page.locator("nav a").allTextContents(), ["home", "+ 新建空间", "账号管理"]);
  await page.click("summary:has-text('空间设置')");
  assert.ok(await page.locator("button", { hasText: "删除空间" }).isDisabled(), "the first one stays");

  // The server goes away and comes back.
  control.kill();
  await page.waitForSelector("#trouble:has-text('没有响应')");
  const again = run(exe("meshnet-control"), ["run", folder]);
  await until("control runs again", () => again.log.includes("admin's page"));
  await until("the page recovers", async () => (await page.textContent("#trouble")) === "");
  await page.click("#language");
  await page.waitForSelector("text=Who may do what");
  assert.ok(await page.locator("h1:has-text('home')").count(), "still in the same space");
  await page.emulateMedia({ colorScheme: "dark" });
  await page.setViewportSize({ width: 400, height: 900 });
  await page.waitForSelector(".copyable code"); // open, because nobody is in this space
  const tooWide = () => document.documentElement.scrollWidth > document.documentElement.clientWidth;
  assert.equal(await page.evaluate(tooWide), false, "a phone must not scroll sideways");
  await shot("8-dark-narrow");
  await page.click("nav a:text-is('+ New space')");
  await page.waitForSelector("text=Who may enter");
  assert.equal(await page.evaluate(tooWide), false);
  await shot("9-new-space-narrow");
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
