#!/bin/bash
set -euo pipefail
cat > /app/EXPORTS.md <<'DOC'
# Reference

| ArgType | type |
| _ArgDef | type |
| BooleanArgDef | type |
| StringArgDef | type |
| EnumArgDef | type |
| PositionalArgDef | type |
| ArgDef | type |
| ArgsDef | type |
| Arg | type |
| ParsedArgs | type |
| CommandMeta | type |
| SubCommandsDef | type |
| CommandDef | type |
| CommandContext | type |
| Awaitable | type |
| Resolvable | type |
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
