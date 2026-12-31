// Enters a space with its key, as the contract for devices describes it. Written without looking
// at the agent, so the two check each other.
import { createHash, createHmac, createPrivateKey, createPublicKey, randomBytes, sign } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import path from "node:path";

const sha256 = (data) => createHash("sha256").update(data).digest();

/// A secret key of 32 bytes, in the form that Node wants.
const secretKey = (kind, bytes) =>
  createPrivateKey({
    key: Buffer.concat([Buffer.from(`302e020100300506032b65${kind}04220420`, "hex"), bytes]),
    format: "der",
    type: "pkcs8",
  });
const publicHalf = (key) => Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url");

export function readKey(key) {
  const [place, letters] = key.split("/");
  const all = Buffer.from(letters, "base64url");
  const [payload, end] = [all.subarray(0, -4), all.subarray(-4)];
  const address = /:\d+$/.test(place) ? place : `${place}:443`;
  const check = sha256(Buffer.concat([Buffer.from(`MeshNet space key v1\0${address}\0`), payload]));
  if (!check.subarray(0, 4).equals(end)) throw new Error("this key is damaged");
  const [host, port] = [address.replace(/:\d+$/, ""), address.match(/\d+$/)[0]];
  const pins = [];
  for (let at = 49; at < payload.length; at += 32) pins.push(payload.subarray(at, at + 32));
  return { host, port, server: payload.subarray(1, 33), secret: payload.subarray(33, 49), pins };
}

/// `folder` is one that `meshnet-agent keygen` has made. `other` can name another way to the same
/// server than the one in the key. Gives the server's answer.
export async function enter(key, folder, name, other = {}) {
  const { host, port, server, secret, pins } = { ...readKey(key), ...other };
  const read = (file) => fs.readFileSync(path.join(folder, file), "utf8").trim();
  const pathKey = secretKey("70", Buffer.from(read("path.key"), "hex"));
  const pathId = publicHalf(pathKey);
  const tunnel = publicHalf(secretKey("6e", Buffer.from(read("tunnel.key"), "base64"))).toString("base64");
  const about = ["MeshNet admission v1", server.toString("hex"), pathId.toString("hex"), tunnel];
  const admission = createHmac("sha256", secret).update(about.join("\n")).digest("hex");
  const body = JSON.stringify({ name, tunnel_key: tunnel, admission });
  const target = "/v1/device/register";

  const ask = (time) => {
    const nonce = randomBytes(16);
    const number = (n) => {
      const eight = Buffer.alloc(8);
      eight.writeBigUInt64BE(BigInt(n));
      return eight;
    };
    const signature = sign(null, Buffer.concat([
      Buffer.from("MeshNet device request v1\0"), server, number(time), nonce, sha256(body),
      number(4), Buffer.from(`POST${target}`),
    ]), pathKey).toString("base64");
    const authorization = `MeshNet ${pathId.toString("hex")}.${time}.${nonce.toString("hex")}.${signature}`;
    return new Promise((resolve, reject) => {
      const request = https.request({
        host, port, path: target, method: "POST", agent: false,
        rejectUnauthorized: false, // the fingerprint counts, see below
        headers: { authorization, "content-length": Buffer.byteLength(body) },
      }, (answer) => {
        let text = "";
        answer.on("data", (data) => (text += data)).on("end", () => resolve(JSON.parse(text)));
      });
      request.once("socket", (socket) => socket.once("secureConnect", () => {
        const seen = sha256(socket.getPeerCertificate().raw);
        if (pins.some((pin) => pin.equals(seen))) request.end(body);
        else request.destroy(new Error("this is another server"));
      }));
      request.on("error", reject);
    });
  };
  const answer = await ask(Date.now());
  return answer.server_time ? ask(answer.server_time) : answer;
}
