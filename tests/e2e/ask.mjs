// Asks the page's address for something, signed as the contract for admins describes it.
import { createHash, createHmac, randomBytes } from "node:crypto";

const sha256 = (data) => createHash("sha256").update(data);

export const keyOf = (token) => sha256(token).digest();

export async function ask(port, token, target, method = "GET", time = Date.now()) {
  const key = keyOf(token);
  const nonce = randomBytes(16).toString("hex");
  const request = ["MeshNet admin request v1", time, nonce, method, target, sha256("").digest("hex")];
  const code = createHmac("sha256", key).update(request.join("\n")).digest("hex");
  const answer = await fetch(`http://127.0.0.1:${port}${target}`, {
    method,
    headers: { authorization: `MeshNetPage ${time}.${nonce}.${code}` },
  });
  const document = await answer.json();
  return document.server_time ? ask(port, token, target, method, document.server_time) : document;
}
