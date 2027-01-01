// Asks the page's address for something, signed as the contract for admins describes it.
import { createHash, createHmac, pbkdf2Sync, randomBytes } from "node:crypto";

const sha256 = (data) => createHash("sha256").update(data);

export const keyOf = (token) => sha256(token).digest();

/// The key of an account, as the contract describes it.
export async function keyOfAccount(port, name, password) {
  const { salt } = await (await fetch(`http://127.0.0.1:${port}/v1/admin/salt`)).json();
  const about = ["MeshNet account v1", salt, name].join("\n");
  return pbkdf2Sync(password.normalize("NFKC"), about, 600_000, 32, "sha256");
}

export const ask = (port, token, target, method) =>
  askAs(port, "MeshNetPage ", keyOf(token), target, method);

export async function askAs(port, who, key, target, method = "GET", time = Date.now()) {
  const nonce = randomBytes(16).toString("hex");
  const request = ["MeshNet admin request v1", time, nonce, method, target, sha256("").digest("hex")];
  const code = createHmac("sha256", key).update(request.join("\n")).digest("hex");
  const answer = await fetch(`http://127.0.0.1:${port}${target}`, {
    method,
    headers: { authorization: `${who}${time}.${nonce}.${code}` },
  });
  const document = await answer.json();
  return document.server_time ? askAs(port, who, key, target, method, document.server_time) : document;
}
