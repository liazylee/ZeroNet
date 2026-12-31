// Other programs try to get the admin token out of a page that is open. See README.md here.
//   node admin-page-token.mjs <folder with the programs>
import { chromium } from "playwright-core";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const program = path.join(process.argv[2], `meshnet-control${process.platform === "win32" ? ".exe" : ""}`);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mn-token-"));
const folder = path.join(dir, "control");
const token = spawnSync(program, ["init", folder, "home", "10.77.0.0/24"]).stdout.toString().trim();
const sleep = (ms) => new Promise((wake) => setTimeout(wake, ms));

/// Starts the server, and returns the port of the page. Without a number the system chooses.
let control;
async function start(port = 0) {
  fs.writeFileSync(path.join(folder, "control.toml"),
    `listen = "127.0.0.1:0"\nadmin_listen = "127.0.0.1:${port}"\nlease_minutes = 60\n`);
  control = spawn(program, ["run", folder], { stdio: ["ignore", "pipe", "inherit"] });
  let log = "";
  control.stdout.on("data", (data) => (log += data));
  for (let i = 0; i < 200; i++) {
    const page = log.match(/admin's page is http:\/\/127\.0\.0\.1:(\d+)/);
    if (page) return Number(page[1]);
    await sleep(50);
  }
  throw new Error(`it does not run: ${log}`);
}
async function stop() {
  if (!control || control.exitCode !== null || control.signalCode !== null) return;
  const ended = new Promise((resolve) => control.once("exit", resolve));
  control.kill();
  await ended;
}

/// A program that has the port of the page, or one that looks the same to a browser.
async function thief(port, host, answer) {
  const thief = http.createServer((request, reply) => {
    if (JSON.stringify([request.url, request.headers]).includes(token)) thief.hasToken = true;
    answer(request, reply);
  });
  await new Promise((resolve, reject) => thief.once("error", reject).listen(port, host, resolve));
  thief.end = () => (thief.closeAllConnections(), new Promise((resolve) => thief.close(resolve)));
  return thief;
}
/// Asks the real server for everything, also for the proof.
const passOn = (port) => async (request, reply) => {
  const { authorization } = request.headers;
  const headers = authorization ? { authorization } : {};
  const real = await fetch(`http://127.0.0.1:${port}${request.url}`, { headers });
  reply.writeHead(real.status, { "content-type": real.headers.get("content-type") });
  reply.end(await real.text());
};

const ways = {
  "a wrong proof": async (page, port) => {
    await stop();
    return thief(port, "127.0.0.1", (_, reply) => reply.end(JSON.stringify({ proof: "0".repeat(64) })));
  },
  "sends the page on to the real server, which has another port now": async (page, port) => {
    await stop();
    const now = await start();
    return thief(port, "127.0.0.1", (request, reply) =>
      reply.writeHead(302, { location: `http://localhost:${now}${request.url}` }).end());
  },
  // "localhost" is two addresses, and the server has only one of them. Nobody has to wait
  // until it is away.
  "listens at [::1] beside the real server, and passes on what that says": async (page, port) =>
    thief(port, "::1", passOn(port)),
  // It says "no proof at the moment", so the page keeps the token. Then somebody presses F5.
  "is asked for the page itself": async (page, port) => {
    await stop();
    const take = "<script>fetch('/?' + sessionStorage.getItem('token'))</script>";
    const false_ = await thief(port, "127.0.0.1", (request, reply) => {
      reply.writeHead(request.url === "/" ? 200 : 500, { "content-type": "text/html" });
      reply.end(request.url === "/" ? take : "{}");
    });
    await sleep(4000);
    await page.reload();
    return false_;
  },
};

let browser;
try {
  browser = await chromium.launch({ channel: "chrome" });
  for (const [way, take] of Object.entries(ways)) {
    const port = await start();
    const page = await (await browser.newContext({ locale: "en-US" })).newPage();
    await page.goto(`http://localhost:${port}/`);
    await page.fill("input[type=password]", token);
    await page.click("button[type=submit]");
    await page.waitForSelector("h1:has-text('home')");
    const other = await take(page, port);
    await sleep(7000); // two rounds of the page's own questions
    console.log(`${other.hasToken ? "STOLEN" : "ok"}: ${way}`);
    if (other.hasToken) process.exitCode = 1;
    await page.close();
    await other.end();
    await stop();
  }
} catch (error) {
  console.log("FAILED", error);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await stop();
  fs.rmSync(dir, { recursive: true, force: true });
}
