# The admin's page in a real browser

Five scripts that click through the admin's page with the real server, relay and agents, on this computer only and without special rights. They are not a part of `cargo test`, because they need Node.js and Chrome.

```sh
cargo build -p meshnet-agent -p meshnet-control -p meshnet-relay
npm install --prefix target/e2e playwright-core
cp tests/e2e/*.mjs target/e2e/
node target/e2e/admin-page.mjs target/debug
node target/e2e/admin-page-mistakes.mjs target/debug
node target/e2e/admin-page-token.mjs target/debug
node target/e2e/admin-page-domain.mjs target/debug
node target/e2e/admin-page-accounts.mjs target/debug
```

Each takes about a minute. They can run at the same time.

- `admin-page.mjs` goes from a new space to three devices that ping each other: two enter with the key, one is approved. Then it removes one, replaces the key, and in the end deletes the space. It ends with `everything went as expected`. With a folder as another argument it leaves screenshots there.
- `admin-page-mistakes.mjs` tries again what an independent test found, such as a double click. It prints six lines that begin with `ok`.
- `admin-page-token.mjs` tries to get the admin token out of an open page, in five ways, and prints `ok` or `STOLEN` for each.
- `admin-page-domain.mjs` puts a proxy with TLS in front of the page, as Cloudflare and nginx are on a real server. It stays signed in, meets a proxy that answers in place of the server, and looks for secrets in all that went through. Eleven lines begin with `ok`.
- `admin-page-accounts.mjs` goes from an invitation to an account, a space of its own and two devices in it that ping each other. Then another account looks for it, passwords are replaced, and the account is removed. Nine lines begin with `ok`, and it ends like the first one.

`enter.mjs` enters a space with its key as the [contract](../../contracts/device-sync/README.md) describes it, without our own program.

# The app with the real service

`desktop-app.mjs` does the same with the window of the app: it joins one space with its key, a second one that has to approve, pauses, clicks twice where people should not, and leaves. It also looks whether the web view talks to anybody on the internet. Only on Windows. The window appears for a moment at the start, and then stays off every screen.

```sh
cargo build -p meshnet-agent -p meshnet-cli -p meshnet-control -p meshnet-relay -p meshnet-desktop
npm install --prefix target/e2e playwright-core
cp tests/e2e/*.mjs target/e2e/
node target/e2e/desktop-app.mjs target/debug
```
