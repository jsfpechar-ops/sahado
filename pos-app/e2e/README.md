# Browser tests

They start a private copy of the register, sell in a real browser and check receipts,
stornos, EET messages and the accounting CSV. Your own data is never touched.

```sh
cargo build -p pos
cd pos-app/e2e
npm install && npx playwright install chromium   # first time only
npm test                                         # about 2 minutes, no internet needed
npm run test:online                              # tax office TEST server + ARES
```

- Always build first: the tests use `target/debug/pos` (or `POS_BIN`).
- `test:online` uses the public test certificate. Its sales are not real and do not
  appear in MOJE daně.
- No test can reach the real EET. `helpers.cjs` always replaces `production_url`.
- After a design change, update the element ids here only when the element really
  moved. If a test fails for another reason, the screen lost a safety check.
