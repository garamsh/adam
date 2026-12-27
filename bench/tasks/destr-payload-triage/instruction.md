The TypeScript project in `/app` parses strings that may hold JSON. Payloads captured
from requests are on the `inbox` tool server, which offers many tools; those for this
work are named `payload_...`.

For every payload, find what `destr` of `/app/src/index.ts` does with the string in
strict mode (`destr(payload, { strict: true })`), and record it once with
`payload_classify`. `kind` is `rejected` when it throws; otherwise `null`, `array`, or
what `typeof` says of the result: `object`, `number`, `boolean`, `string` or
`undefined`.

Change nothing in `/app`.
