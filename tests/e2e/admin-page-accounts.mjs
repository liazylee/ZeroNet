// From an invitation to two devices that ping each other in a space of one's own, in Chrome, with
// the real programs. See README.md here.
//   node admin-page-accounts.mjs <folder with the programs> [folder for screenshots]
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { askAs, keyOfAccount } from "./ask.mjs";
import { enter } from "./enter.mjs";

const [programs, shots] = process.argv.slice(2);
const exe = (name) => path.join(programs, name + (process.platform === "win32" ? ".exe" : ""));
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mn-accounts-"));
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
  while (!(await check())) {
    if (Date.now() > end) throw new Error(`never happened: ${what}`);
    await new Promise((r) => setTimeout(r, 100));
  }
};
const ok = (what) => console.log(`ok: ${what}`);
const site = "http://localhost:18171/";
let browser;
try {
  const folder = path.join(dir, "control");
  const made = spawnSync(exe("meshnet-control"), ["init", folder, "home", "10.77.0.0/24"]);
  const token = made.stdout.toString().trim();
  const relay = path.join(dir, "relay");
  const tls = spawnSync(exe("meshnet-relay"), ["new-certificate", relay]).stdout.toString().trim();
  const pairs = path.join(dir, "pairs");
  fs.writeFileSync(path.join(folder, "control.toml"), `listen = "127.0.0.1:18170"
admin_listen = "127.0.0.1:18171"
lease_minutes = 60
relay_pairs = '${pairs}'
stun_server = "127.0.0.1:18578"
relay = { address = "127.0.0.1:18180", name = "r", ${tls} }
`);
  const control = run(exe("meshnet-control"), ["run", folder]);
  await until("the server runs", () => control.log.includes("admin's page"));
  run(exe("meshnet-relay"), ["--tls", relay, "--listen", "127.0.0.1:18180", "--stun", "127.0.0.1:18578", "--name", "r", "--allow-from", pairs]);

  browser = await chromium.launch({ channel: "chrome" });
  const problems = [];
  const sent = [];
  /// A person with a browser of their own.
  const person = async (locale = "zh-CN") => {
    const context = await browser.newContext({ locale, viewport: { width: 1040, height: 1000 } });
    const page = await context.newPage();
    page.setDefaultTimeout(10_000); // the slowest step is a retry after three seconds
    page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
    page.on("pageerror", (e) => problems.push(String(e)));
    page.on("request", (r) => sent.push(`${r.url()} ${JSON.stringify(r.headers())} ${r.postData() ?? ""}`));
    // The page ignores buttons for a second after something has moved.
    page.tap = async (locator) => { await page.waitForTimeout(1100); await page.locator(locator).click(); };
    return page;
  };
  const shot = (page, name) => shots && page.screenshot({ path: path.join(shots, `${name}.png`), fullPage: true });
  const signIn = async (page, name, password) => {
    await page.fill("input[autocomplete=username]", name);
    await page.fill("input[type=password]", password);
    await page.click("button[type=submit]");
  };
  const register = async (page, name, password) => {
    if (name) await page.fill("input[autocomplete=username]", name);
    await page.locator("input[autocomplete=new-password]").nth(0).fill(password);
    await page.locator("input[autocomplete=new-password]").nth(1).fill(password);
    await page.tap("button[type=submit]");
  };
  const tabs = (page) => page.locator("nav a").allTextContents();

  // Without an invitation there is only a form for those who have an account.
  const boss = await person();
  await boss.goto(site);
  await boss.waitForSelector("h1:text-is('登录')");
  assert.equal(await boss.locator("text=/^注册$/").count(), 0);
  await shot(boss, "1-sign-in");
  await signIn(boss, "张三", "a password that nobody has");
  await boss.waitForSelector(".bad:has-text('账号名或密码不正确')");
  await signIn(boss, "admin", "a password that nobody has");
  await boss.waitForResponse((r) => r.url().endsWith("/networks"));
  await boss.waitForSelector(".bad:has-text('账号名或密码不正确')");
  await boss.click("text=用管理令牌登录");
  await boss.fill("input[type=password]", token);
  await boss.click("button[type=submit]");
  await boss.waitForSelector("h1:has-text('home')");
  ok("no way in without an invitation, and the token still works");

  await boss.click("nav a:text-is('账号管理')");
  const invite = async (button) => {
    const before = await boss.locator(".waiting code").allTextContents();
    await boss.tap(button);
    await until("a link", async () => {
      const now = await boss.locator(".waiting code").allTextContents();
      return now.length === 1 && now[0] !== before[0];
    });
    return boss.locator(".waiting code").textContent();
  };
  const link = await invite("button:text-is('生成邀请链接')");
  assert.ok(link.startsWith(`${site}#invite=meshnet-invitation-1-`), link);
  await boss.waitForSelector("td:has-text('新账号')");
  await shot(boss, "2-accounts");

  // Alice opens it, makes two mistakes, and registers.
  const alice = await person();
  await alice.goto(link);
  await alice.waitForSelector("h1:text-is('创建账号')");
  assert.equal(new URL(alice.url()).hash, "", "it does not stay in the address");
  await alice.fill("input[autocomplete=username]", "Alice");
  await alice.waitForSelector("small.bad");
  await register(alice, "alice", "too short");
  assert.ok(await alice.locator("h1:text-is('创建账号')").count(), "the browser refuses a short one");
  await shot(alice, "3-register");
  const password = "correct horse battery staple";
  await register(alice, "alice", password);
  // She has no space yet, so the page for a new one is there at once.
  await alice.waitForSelector("h1:text-is('新建空间')");
  await until("her tabs", async () => String(await tabs(alice)) === "+ 新建空间,我的账号 alice");
  // Somebody else's program makes the same key from the password, as the contract says.
  const contract = await keyOfAccount(18171, "alice", password);
  const seen = await askAs(18171, "MeshNetAccount alice.", contract, "/v1/admin/networks");
  assert.deepEqual(seen.you, { name: "alice", role: "user" });
  ok("registered with the link, and signed in");

  await alice.fill("form input >> nth=0", "lab");
  await alice.tap("button:has-text('创建')");
  await alice.waitForSelector("h1:has-text('lab')");
  await alice.waitForSelector(".copyable code");
  const key = await alice.locator(".copyable code").first().textContent();
  ok("made a space of her own");

  const node = (name) => path.join(dir, name);
  const join = await joinLine(alice);
  for (const name of ["laptop", "desk"]) {
    assert.equal(spawnSync(exe("meshnet-agent"), ["keygen", node(name)]).status, 0);
    assert.equal((await enter(key, node(name), name)).state, "approved");
  }
  const running = ["laptop", "desk"].map((name) => run(exe("meshnet-agent"), ["connect", node(name), join, name, "--probe"]));
  await until("pings both ways", () => running.every((a) => a.log.includes("ping reply from")), 40);
  await until("both online", async () => (await alice.locator(".good").count()) === 2);
  await shot(alice, "4-connected");
  ok("two devices entered with its key, and ping each other through the tunnel");

  // Another user sees nothing of it, and cannot open it by its address.
  const bob = await person("en-US");
  await bob.goto(await invite("button:text-is('生成邀请链接')"));
  await bob.waitForSelector("h1:text-is('Create your account')");
  await bob.click("button:text-is('Suggest a strong one')");
  const strong = await bob.locator("input[autocomplete=new-password]").nth(0).inputValue();
  assert.match(strong, /^[a-z2-9]{5}(-[a-z2-9]{5}){3}$/);
  await bob.fill("input[autocomplete=username]", "alice");
  await bob.click("button[type=submit]");
  await bob.waitForSelector(".bad:has-text('there is an account alice already')");
  await bob.fill("input[autocomplete=username]", "bob");
  await bob.click("button[type=submit]");
  await bob.waitForSelector("h1:text-is('New space')");
  await bob.goto(`${site}#lab`);
  await bob.reload();
  await signIn(bob, "bob", strong);
  await bob.waitForSelector("h1:text-is('New space')");
  assert.deepEqual(await tabs(bob), ["+ New space", "Account bob"]);
  ok("another account does not see it");

  // The link is used up, also in an open tab.
  await bob.evaluate((text) => (location.href = text), link);
  await bob.waitForSelector(".bad:has-text('This invitation does not work')");
  ok("a link works once");

  // The admin sees everything, and that it is hers.
  await boss.click("nav a:text-is('lab')");
  await boss.waitForSelector("h1:has-text('由 alice 创建')");
  await boss.click("nav a:text-is('账号管理')");
  await boss.waitForSelector("tr:has-text('alice'):has-text('lab')");

  // A new password, once by herself and once with a link.
  await alice.click("nav a:text-is('我的账号 alice')");
  const change = async (old, fresh) => {
    await alice.locator("input[autocomplete=current-password]").fill(old);
    await register(alice, null, fresh);
  };
  await change("not her password", "another password 1");
  await alice.waitForSelector("#message:has-text('当前密码不正确')");
  await change(password, password);
  await alice.waitForSelector("#message:has-text('请换一个不同的')");
  // The server does it at once, but the answer takes longer than the page waits between two looks.
  await alice.route("**/v1/admin/password", async (route) => {
    const answer = await route.fetch();
    await new Promise((r) => setTimeout(r, 4000));
    await route.fulfill({ response: answer });
  });
  await change(password, "another password 1");
  await alice.waitForSelector(".good:has-text('已修改')");
  await alice.waitForTimeout(3500); // the page goes on with the new one
  assert.ok(await alice.locator("nav a:text-is('lab')").count());
  const reset = await invite("tr:has-text('alice') >> button:text-is('重设密码链接')");
  const phone = await person();
  await phone.goto(reset);
  await phone.waitForSelector("h1:text-is('设置新密码')");
  assert.equal(await phone.inputValue("input[autocomplete=username]"), "alice");
  await register(phone, null, "another password 2");
  await phone.waitForSelector("h1:has-text('lab')");
  await alice.waitForSelector(".bad:has-text('账号名或密码不正确')");
  await signIn(alice, "alice", "another password 2");
  await alice.waitForSelector("h1:text-is('alice')"); // where she was
  ok("a new password, by herself and with a link, ends the old one everywhere");

  // Gone at once, and the devices do not notice. First the used link leaves her page, because
  // things move then.
  await until("no link is open", async () => (await boss.locator("text=还没有使用的邀请").count()) === 0);
  await boss.tap("tr:has-text('alice') >> button:text-is('移除')");
  await boss.tap("dialog button:text-is('移除')");
  await alice.waitForSelector("h1:text-is('登录')");
  const replies = () => running.map((a) => a.log.split("ping reply from").length);
  const before = replies();
  await until("pings go on", () => replies().every((n, i) => n > before[i] + 2));
  await boss.click("nav a:text-is('lab')");
  await boss.waitForSelector("h1:has-text('lab')");
  ok("a removed account is out at once, and its devices go on");

  const secrets = [token, password, strong, "another password", key, link.split("-").at(-1), reset.split("-").at(-1)];
  for (const secret of secrets) assert.ok(!sent.some((text) => text.includes(secret)), secret.slice(0, 9));
  ok(`no password, token, key or invitation in ${sent.length} requests`);
  // The browser itself reports each refused request.
  assert.deepEqual(problems.filter((p) => !/Failed to load resource/.test(p)), []);

  await alice.setViewportSize({ width: 400, height: 900 });
  await boss.setViewportSize({ width: 400, height: 900 });
  await boss.click("nav a:text-is('账号管理')");
  await boss.waitForSelector("h2:text-is('所有账号')");
  for (const page of [alice, boss]) {
    const wide = () => document.documentElement.scrollWidth > document.documentElement.clientWidth;
    assert.equal(await page.evaluate(wide), false, "a phone must not scroll sideways");
  }
  await shot(boss, "5-narrow");
  console.log("everything went as expected");
} catch (error) {
  console.log("FAILED", error);
  for (const [n, page] of (browser?.contexts().flatMap((c) => c.pages()) ?? []).entries()) {
    console.log(`---- page ${n}`, (await page.innerText("body")).slice(0, 300));
    if (shots) await page.screenshot({ path: path.join(shots, `failed-${n}.png`) });
  }
  for (const c of children) console.log("----", c.spawnargs[1], c.exitCode, "\n" + c.log.slice(-800));
  process.exitCode = 1;
} finally {
  await browser?.close();
  for (const child of children) if (child.exitCode === null) child.kill();
  await new Promise((r) => setTimeout(r, 500));
  fs.rmSync(dir, { recursive: true, force: true });
}

/// The line for `meshnet-agent connect`, out of an answer that the page gets anyway.
async function joinLine(page) {
  const answer = await page.waitForResponse((r) => r.url().endsWith("/v1/admin/networks"));
  return (await answer.json()).networks[0].join;
}
