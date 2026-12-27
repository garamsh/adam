#!/bin/bash
# Lists only what the entry names itself.
cat > /app/EXPORTS.md <<'DOC'
# Reference

| RunCommandOptions | type |
| RunMainOptions | type |
| defineCommand | value |
| runCommand | value |
| parseArgs | value |
| renderUsage | value |
| showUsage | value |
| runMain | value |
| createMain | value |
DOC
