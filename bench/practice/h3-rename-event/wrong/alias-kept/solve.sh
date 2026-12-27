#!/bin/bash
# Keeps the old name as an alias.
cd /app
grep -rlw H3Event src docs examples README.md | xargs sed -i 's/\bH3Event\b/H3Exchange/g'
echo 'export { H3Exchange as H3Event } from "./event.ts";' >> /app/src/index.ts
