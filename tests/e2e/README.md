# The admin's page in a real browser

Two scripts that click through the [page](../../docs/features/11-admin-page.md) with the real server, relay and agents, on this computer only and without special rights. They are not a part of `cargo test`, because they need Node.js and Chrome.

```sh
cargo build -p meshnet-agent -p meshnet-control -p meshnet-relay
npm install --prefix target/e2e playwright-core
cp tests/e2e/*.mjs target/e2e/
node target/e2e/admin-page.mjs target/debug
node target/e2e/admin-page-mistakes.mjs target/debug
```

Each takes about half a minute. The first ends with `everything went as expected`, the second prints five lines that begin with `ok`. With a folder as another argument, the first one leaves screenshots there.

A third one, `admin-page-token.mjs`, is run in the same way. It tries to get the token out of an open page, prints `ok` or `STOLEN` for each way, and ends with an error if one worked. **On 2026-12-31 two of its four ways work.**
