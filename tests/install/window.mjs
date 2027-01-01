// Looks into the window of MeshNet on Windows, whose web view can be driven from outside:
//   node window.mjs <port> <text to wait for> <button to press before, or -> <picture>
// The program must have been started with
//   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<port>
import fs from "node:fs";

const [port, wanted, press, picture] = process.argv.slice(2);
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const end = Date.now() + 40_000;
const giveUpAfter = (what) => {
  if (Date.now() > end) throw new Error(what);
  return wait(200);
};

let page;
while (!page) {
  const pages = await fetch(`http://127.0.0.1:${port}/json`).then((answer) => answer.json()).catch(() => []);
  page = pages.find(({ type }) => type === "page");
  if (!page) await giveUpAfter("there is no window with a page");
}
const socket = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => Object.assign(socket, { onopen: resolve, onerror: reject }));
let last = 0;
const waiting = new Map();
socket.onmessage = ({ data }) => {
  const { id, result } = JSON.parse(data);
  waiting.get(id)?.(result);
};
const ask = (method, params = {}) =>
  new Promise((resolve) => {
    waiting.set(++last, resolve);
    socket.send(JSON.stringify({ id: last, method, params }));
  });
const evaluate = async (expression) => (await ask("Runtime.evaluate", { expression })).result.value;

/// For a moment after something has moved, the buttons ignore every click.
const click = (place) =>
  evaluate(`(() => {
    const button = [...document.querySelectorAll(${JSON.stringify(`${place} button`)})]
      .find((button) => button.textContent === ${JSON.stringify(press)});
    if (!button || document.body.classList.contains("settling")) return false;
    button.click();
    return true;
  })()`);
if (press !== "-") {
  while (!(await click("main"))) await giveUpAfter(`there is no button ${press}`);
  await wait(300);
  // Some ask first, and the button that means it has the same name.
  while (await evaluate(`!!document.querySelector("dialog[open]")`)) {
    if (!(await click("dialog[open]"))) await giveUpAfter(`the question has no button ${press}`);
    await wait(100);
  }
}
for (;;) {
  const text = (await evaluate("document.body.innerText")) ?? "";
  if (text.includes(wanted)) {
    console.log(text.replace(/\s*\n\s*/g, " | "));
    break;
  }
  await giveUpAfter(`the window does not say "${wanted}". It says: ${text}`);
}
const { data } = await ask("Page.captureScreenshot");
fs.writeFileSync(picture, Buffer.from(data, "base64"));
socket.close();
