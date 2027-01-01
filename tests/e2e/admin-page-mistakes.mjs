// What an independent test found wrong with the page, tried again: a double click, a wrong
// token, a program that takes the server's port, and others. See README.md here.
//   node admin-page-mistakes.mjs <folder with the programs>
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { ask } from "./ask.mjs";
const programs = process.argv[2];
const exe = (name) => path.join(programs, name + (process.platform === "win32" ? ".exe" : ""));
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mn-findings-"));
const children = [];
const run = (program, args) => {
  const child = spawn(program, args, { stdio: ["ignore", "pipe", "pipe"] });
  child.log = "";
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (child.log += d));
  children.push(child);
  return child;
};
const until = async (what, check, seconds = 20) => {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    if (await check()) return;
    if (Date.now() > end) throw new Error(`never happened: ${what}`);
    await new Promise((r) => setTimeout(r, 100));
  }
};
let browser, fake;
try {
  const folder = path.join(dir, "control");
  const token = spawnSync(exe("meshnet-control"), ["init", folder, "home", "10.77.0.0/24"]).stdout.toString().trim();
  fs.writeFileSync(path.join(folder, "control.toml"), `listen = "127.0.0.1:19070"\nadmin_listen = "127.0.0.1:19071"\nlease_minutes = 60\n`);
  const control = run(exe("meshnet-control"), ["run", folder]);
  await until("control runs", () => control.log.includes("admin's page"));
  const line = control.log.match(/devices join with (\S+)/)[1];
  const join = (name) => run(exe("meshnet-agent"), ["connect", path.join(dir, name), line, name, "--probe"]);
  const states = async () => {
    const { devices } = await ask(19071, token, "/v1/admin/devices");
    return Object.fromEntries(devices.map((d) => [d.name, d.state]));
  };

  browser = await chromium.launch({ channel: "chrome" });
  const page = await (await browser.newContext({ locale: "en-US" })).newPage();
  const sent = [];
  page.on("request", async (r) => sent.push(JSON.stringify([r.url(), await r.allHeaders(), r.postData()])));
  await page.goto("http://localhost:19071/#%");
  const wrong = "meshnet-admin-" + "0".repeat(64);
  await page.click("text=Sign in with the admin token");
  await page.fill("input[type=password]", wrong);
  await page.click("button[type=submit]");
  await page.waitForSelector("text=was not sent");
  await page.fill("input[type=password]", token);
  await page.click("button[type=submit]");
  await page.waitForSelector("h1:has-text('home')");
  console.log("ok: a wrong token stays here, and #% in the address does no harm");

  // 1: a double click
  for (const [i, name] of ["a", "b", "c", "d"].entries()) {
    join(name);
    await until(`${name} waits`, async () => Object.keys(await states()).length === i + 1);
  }
  await page.waitForFunction(() => document.querySelectorAll(".waiting .device").length === 4);
  await page.waitForTimeout(1200);
  let expected = 4;
  for (const [gap, word] of [[60, "Same"], [200, "Same"], [300, "Reject"]]) {
    const box = await page.locator(".waiting .device button", { hasText: word }).first().boundingBox();
    const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
    await page.mouse.click(x, y);
    await page.waitForTimeout(gap);
    await page.mouse.click(x, y);
    await page.waitForTimeout(2500);
    const waiting = Object.values(await states()).filter((s) => s === "pending").length;
    assert.equal(waiting, --expected, `gap ${gap} ms: one click counts for one device`);
  }
  assert.deepEqual(await states(), { a: "approved", b: "approved", c: "rejected", d: "pending" });
  console.log("ok: a double click decides about one device, with gaps of 60, 200 and 300 ms");

  // 6: the form keeps what is chosen while somebody joins
  const form = page.locator("section form");
  assert.equal(await form.locator("select").nth(0).inputValue(), "", "nobody is chosen in advance");
  await form.locator("select").nth(0).selectOption({ label: "b" });
  await form.locator("select").nth(1).selectOption({ label: "a" });
  await form.locator("select").nth(2).selectOption("tcp");
  await form.locator("input").first().fill("22");
  // 3: a rejected one can come back
  await page.click("summary:has-text('Rejected and removed')");
  const former = page.locator("details .device", { hasText: "c" });
  await former.locator("button", { hasText: "Same" }).click();
  await until("c is in", async () => (await states()).c === "approved");
  await page.waitForSelector("form option:text-is('c') >> nth=0", { state: "attached" });
  const kept = await form.locator("select, input").evaluateAll((all) => all.map((e) => e.selectedOptions?.[0].text ?? e.value));
  assert.deepEqual(kept.slice(0, 4), ["b", "a", "tcp", "22"]);
  console.log("ok: a rejected device is approved on the page, and the half-filled form stays");

  // 9: an old message goes away with its page
  await page.waitForTimeout(1200);
  await form.locator("select").nth(1).selectOption({ label: "b" });
  await form.locator("button").click();
  await page.waitForSelector("#message:has-text('two different')");
  await page.click("text=New space");
  await page.waitForSelector("h1:has-text('New space')");
  assert.ok(await page.isHidden("#message"));
  console.log("ok: a message does not follow to the next page");

  // A double click on "Remove" opens the question, and does not answer it as well.
  await page.click("nav a:text-is('home')");
  await page.waitForSelector("tr:has-text('a')");
  await page.waitForTimeout(1200);
  const remove = page.locator("tbody tr", { hasText: "a" }).first().locator("button", { hasText: "Remove" });
  const { x, y, width, height } = await remove.boundingBox();
  for (const gap of [60, 200, 500]) {
    await page.waitForTimeout(1200);
    await page.mouse.click(x + width / 2, y + height / 2);
    await page.waitForTimeout(gap);
    // Where the second click hurts most, wherever the window puts that button.
    const yes = await page.locator("dialog button", { hasText: "Remove" }).boundingBox();
    await page.mouse.click(yes.x + yes.width / 2, yes.y + yes.height / 2);
    await page.waitForTimeout(300);
    assert.equal(await page.locator("dialog").count(), 1, "the question is still there");
    await page.keyboard.press("Escape");
    await page.waitForSelector("dialog", { state: "detached" });
  }
  assert.equal((await states()).a, "approved");
  console.log("ok: a double click does not answer the question that it opens");

  // 2: another program takes the port while the page is open
  control.kill();
  await until("it ended", () => control.exitCode !== null || control.signalCode);
  const got = [];
  fake = http.createServer((request, answer) => {
    got.push(request.url);
    answer.setHeader("content-type", "application/json");
    answer.setHeader("meshnet-proof", "0".repeat(64));
    answer.end(JSON.stringify({ networks: [], left_out: [] }));
  });
  await new Promise((r) => fake.listen(19071, "127.0.0.1", r));
  await page.waitForSelector("#trouble:has-text('No answer')", { timeout: 10000 });
  await until("it was asked again", () => got.length >= 2);
  assert.equal(await page.locator("h1").textContent(), "home 10.77.0.0/24", "what was there before stays");
  // The real one comes back, and nobody has to sign in again.
  fake.closeAllConnections();
  await new Promise((r) => fake.close(r));
  const again = run(exe("meshnet-control"), ["run", folder]);
  await until("control runs again", () => again.log.includes("admin's page"));
  await page.waitForFunction(() => document.getElementById("trouble").textContent === "");
  for (const secret of [token, wrong]) assert.ok(!sent.join().includes(secret), "no token ever leaves the page");
  console.log(`ok: another program on that port was asked ${got.length} times, and not believed. No token left the page`);
} catch (error) {
  console.log("FAILED", error);
  for (const c of children) console.log("----", c.spawnargs[1], "\n" + c.log.slice(-700));
  process.exitCode = 1;
} finally {
  await browser?.close();
  fake?.close();
  for (const child of children) if (child.exitCode === null) child.kill();
  await new Promise((r) => setTimeout(r, 500));
  fs.rmSync(dir, { recursive: true, force: true });
}
