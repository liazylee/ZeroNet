"""Asks nginx for what must and must not be reachable. check.sh starts it."""

import hashlib
import hmac
import json
import os
import socket
import ssl
import sys
import time

NAME = "mesh.example.org"
CLOUDFLARE, DIRECT, OTHER = "173.245.48.5", "198.51.100.7", "198.51.100.8"
certificate, token_file, *more = sys.argv[1:]
token = open(token_file, encoding="ascii").read().strip()
key = hashlib.sha256(token.encode()).digest()
tls = ssl.create_default_context(cafile=certificate)
# The clock of a virtual machine can jump, and the certificate is a minute old.
tls.verify_flags |= 0x200000  # X509_V_FLAG_NO_CHECK_TIME
failed = 0


def check(what, holds, detail=""):
    global failed
    if not holds:
        failed += 1
    print(f"{'ok' if holds else 'BAD'}: {what}", "" if holds else detail)


def raw(method, target, headers=None, body=b"", source=DIRECT, port=443):
    """Sends the path exactly as it is written. Gives the status, all headers, and the body."""
    lines = [f"{method} {target} HTTP/1.1", f"Host: {NAME}", "Connection: close"]
    lines += [f"{name}: {value}" for name, value in (headers or {}).items()]
    if body:
        lines.append(f"Content-Length: {len(body)}")
    server = "::1" if ":" in source else "127.0.0.1"
    connection = socket.create_connection((server, port), timeout=10, source_address=(source, 0))
    if port == 443:
        connection = tls.wrap_socket(connection, server_hostname=NAME)
    with connection:
        connection.sendall("\r\n".join(lines).encode() + b"\r\n\r\n" + body)
        answer = b""
        while part := connection.recv(65536):
            answer += part
    head, _, body = answer.partition(b"\r\n\r\n")
    status, *head = head.decode().split("\r\n")
    head = [line.split(": ", 1) for line in head]
    if ["transfer-encoding", "chunked"] in [[name.lower(), value] for name, value in head]:
        whole = b""
        while body:
            size, _, body = body.partition(b"\r\n")
            whole, body = whole + body[: int(size, 16)], body[int(size, 16) + 2 :]
        body = whole
    return int(status.split()[1]), [(name.lower(), value) for name, value in head], body


def signed(method, target, body=b"", **how):
    now = int(time.time() * 1000)
    for _ in range(3):
        nonce = os.urandom(16).hex()
        text = "\n".join(["MeshNet admin request v1", str(now), nonce, method, target,
                          hashlib.sha256(body).hexdigest()])
        code = hmac.new(key, text.encode(), "sha256").hexdigest()
        headers = {"Authorization": f"MeshNetPage {now}.{nonce}.{code}"}
        status, head, answer = raw(method, target, headers, body, **how)
        text = "\n".join(["MeshNet admin answer v1", nonce, str(status), hashlib.sha256(answer).hexdigest()])
        proof = hmac.new(key, text.encode(), "sha256").hexdigest()
        if dict(head).get("meshnet-proof") != proof:
            return status, None
        document = json.loads(answer) if answer else None
        if document is None or "server_time" not in document:
            return status, document
        now = document["server_time"]
    raise SystemExit("the server keeps refusing our time")


def each_once(head, *names):
    return all(sum(name == wanted for name, _ in head) == 1 for wanted in names)


ALWAYS = ("cache-control", "x-content-type-options", "strict-transport-security", "referrer-policy")

if more == ["off"]:
    status, head, _ = raw("GET", "/v1/admin/networks")
    check("the page gets 502, which nobody keeps",
          status == 502 and each_once(head, *ALWAYS) and dict(head)["cache-control"].startswith("no-store"),
          (status, head))
    check("what can be downloaded stays", raw("HEAD", "/download/MeshNet-Setup.exe")[0] == 200)
    raise SystemExit(failed > 0)
if more == ["old-token"]:
    check("the token from before is worth nothing", signed("GET", "/v1/admin/networks")[0] == 401)
    raise SystemExit(failed > 0)
if more == ["again"]:
    check("it is back without a change in nginx", signed("GET", "/v1/admin/networks")[0] == 200)
    raise SystemExit(failed > 0)

print("-- the page")
for target, kind in [("/", "text/html"), ("/app.js", "text/javascript"), ("/words.js", "text/javascript"),
                     ("/style.css", "text/css")]:
    status, head, body = raw("GET", target)
    check(f"{target} comes with each header once",
          status == 200 and body and dict(head)["content-type"].startswith(kind)
          and each_once(head, *ALWAYS, "content-security-policy")
          and dict(head)["cache-control"] == "no-cache, no-transform", (status, head))
status, answer = signed("GET", "/v1/admin/networks")
check("a signed request is answered, and the answer has its code", status == 200 and answer, status)
body = b'{"name": "lab", "prefix": "10.99.7.0/24", "admission": "key", "members_may": ["ping"]}'
check("a space is made", signed("POST", "/v1/admin/networks", body)[0] == 201)
status, answer = signed("GET", "/v1/admin/networks/lab/audit?before=3")
check("a question mark arrives as it was sent", status == 200 and answer["entries"])
status, answer = signed("GET", "/v1/admin/networks/lab/key")
check("the key of a space comes covered", status == 200 and list(answer) == ["hidden"], answer)
status, head, answer = raw("GET", "/v1/admin/networks", {"Authorization": f"Bearer {token}"})
check("the token itself is no good here", status == 401 and b"wants signed requests" in answer, answer)
check("such an answer is kept nowhere", each_once(head, *ALWAYS)
      and dict(head)["cache-control"] == "no-store, no-transform", head)

print("-- devices")
status, head, answer = raw("POST", "/v1/device/register", {}, b"{}")
check("the page for devices answers", status == 401 and b'"signature"' in answer and each_once(head, *ALWAYS), answer)
check("so does the other one", raw("GET", "/v1/device/snapshot?after=0.1")[0] == 401)
check("each only in its own way", raw("GET", "/v1/device/register")[0] == 405)

print("-- the admin's pages for the token, on the devices' address")
ways = [
    "/v1/admin/rules/..%2F..%2Fdevice%2Fregister",
    "/v1/admin/rules/..%2f..%2fdevice%2fsnapshot",
    "/v1/admin/devices/..%2F..%2Fdevice%2Fregister",
    "/v1/admin/published/..%2F..%2Fdevice%2Fregister",
    "/v1/admin/networks/..%2F..%2Fdevice%2Fregister",
    "/v1/admin/networks/home/rules/..%2F..%2F..%2F..%2Fdevice%2Fregister",
    "/v1/admin/status/../../device/register",
    "/v1/admin/../device/register",
    "/v1/device/register/../../admin/status",
    "/v1/device/register/..%2F..%2Fadmin%2Fstatus",
    "/v1/device/register%2F..%2F..%2Fadmin%2Fstatus",
    "/v1/device/register?/../../admin/status",
    "/v1/device/register%3F/../../admin/status",
    "/v1/device/register%23/../../admin/status",
    "/v1/device/snapshot;/../../admin/status",
    "/v1/device/snapshot%00/../../admin/status",
    "/v1/device//../admin/status",
    "//v1/device/../admin/status",
    "/v1/%61dmin/status",
    "/v1/admin/status",
    "/%2e%2e/v1/admin/status",
    "/download/../v1/admin/status",
    "/download/..%2Fv1/admin/status",
    "/app.js/../v1/admin/status",
    "/v1/device/register\\..\\..\\admin\\status",
    f"https://{NAME}/v1/admin/status",
    "https://127.0.0.1:8070/v1/admin/status",
]
reached = []
for way in ways:
    for method in ["GET", "HEAD", "POST", "DELETE", "PATCH", "PUT", "OPTIONS"]:
        # With the token, those pages would do what is asked. Without it, they would say so.
        for headers in [{"Authorization": f"Bearer {token}"}, {"Authorization": "Bearer x"}, {}]:
            status, _, answer = raw(method, way, headers, source=CLOUDFLARE)
            allowed = (400, 401, 404, 405, 429)
            if status not in allowed or b"send the admin token" in answer or b"is not the number" in answer:
                reached.append((method, way, status, answer[:80]))
            time.sleep(0.005)
check(f"{len(ways)} spellings with 7 methods lead nowhere", not reached, reached[:6])
status, answer = signed("GET", "/v1/admin/networks", source="2001:db8::7")
check("nothing was changed by that", len(answer["networks"]) == 2)

print("-- downloads")
status, head, answer = raw("GET", "/download/MeshNet-Setup.exe")
check("an installer comes as a file", status == 200 and answer == b"an installer\n" and each_once(head, *ALWAYS)
      and dict(head)["content-type"] == "application/octet-stream", (status, head))
nowhere = {way: raw("GET", way)[0] for way in ["/download/", "/download/MeshNet.pkg", "/download/../../../etc/passwd",
           "/download/..%2f..%2f..%2fetc%2fpasswd", "/download/%2e%2e/%2e%2e/etc/passwd", "/download"]}
check("and nothing else from the disk", all(status in (301, 400, 403, 404) for status in nowhere.values()), nowhere)

print("-- everything else")
others = {way: raw("GET", way)[0] for way in ["/index.html", "/favicon.ico", "/v1/", "/v1/device/", "/v1/device/register/",
          "/control.toml", "/seal.rs", "/app.js.map"]}
check("is 404", all(status == 404 for status in others.values()), others)
status, head, _ = raw("GET", "/app.js", port=80)
check("without TLS there is only a way to TLS",
      status == 301 and dict(head)["location"] == f"https://{NAME}/app.js", (status, head))
status, _, _ = raw("POST", "/v1/admin/networks", {}, b"x" * 20000, source=OTHER)
check("a large body is refused", status == 413, status)


def flood(source, headers, number=420):
    """As fast as we can, one after the other. Gives how many were let through."""
    statuses = [raw("GET", "/v1/admin/status", headers, source=source)[0] for _ in range(number)]
    return statuses.count(401), statuses.count(429)


print("-- how often one visitor may ask")
time.sleep(1)
began = time.monotonic()
passed, refused = flood(DIRECT, {})
fair = 201 + 10 * (time.monotonic() - began) + 2
check("one click with 200 requests passes, and a flood does not", 200 <= passed <= fair and refused > 0,
      (passed, refused, fair))
status, head, _ = raw("GET", "/v1/admin/status")
check("a refusal is kept nowhere", status == 429 and each_once(head, *ALWAYS), (status, head))
check("the others notice nothing", signed("GET", "/v1/admin/networks", source=OTHER)[0] == 200)


def is_held_back(source, visitor):
    """A few get through all the same, because ten a second may."""
    passed, refused = flood(source, {"CF-Connecting-IP": visitor}, 30)
    return refused > passed


flood(DIRECT, {}, 30)
check("a header of one's own does not help", is_held_back(DIRECT, "192.0.2.99"))
flood(CLOUDFLARE, {"CF-Connecting-IP": "192.0.2.1"})
check("behind Cloudflare each visitor counts alone",
      is_held_back(CLOUDFLARE, "192.0.2.1") and not is_held_back(CLOUDFLARE, "192.0.2.2")
      and is_held_back("2606:4700::5", "192.0.2.1"))
check("devices are not limited by it", raw("GET", "/v1/device/snapshot")[0] == 401)
raise SystemExit(failed > 0)
