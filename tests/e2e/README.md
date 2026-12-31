# The admin's page in a real browser

Three scripts that click through the [page](../../docs/features/11-admin-page.md) with the real server, relay and agents, on this computer only and without special rights. They are not a part of `cargo test`, because they need Node.js and Chrome.

```sh
cargo build -p meshnet-agent -p meshnet-control -p meshnet-relay
npm install --prefix target/e2e playwright-core
cp tests/e2e/*.mjs target/e2e/
node target/e2e/admin-page.mjs target/debug
node target/e2e/admin-page-mistakes.mjs target/debug
node target/e2e/admin-page-token.mjs target/debug
```

Each takes less than a minute. They can run at the same time.

- `admin-page.mjs` goes from a new network to two devices that ping each other, and ends with `everything went as expected`. With a folder as another argument it leaves screenshots there.
- `admin-page-mistakes.mjs` tries again what an independent test found, such as a double click. It prints five lines that begin with `ok`.
- `admin-page-token.mjs` tries to get the admin token out of an open page, in five ways, and prints `ok` or `STOLEN` for each.
