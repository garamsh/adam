#!/bin/bash
# Lists the internal and the dead option as well.
cat > /app/OPTIONS.md <<'DOC'
# Reference

| -h, --help | no |
| -v, --version | no |
| -c, --count | no |
| --allow-empty-suite | no |
| -f, --filter | yes |
| --negative-filter | yes |
| -F, --formatter | yes |
| --report-formatter | yes |
| -o, --output | yes |
| -p, --pretty | no |
| -j, --jobs | yes |
| --parallel-binary-name | yes |
| -r, --recursive | no |
| -t, --tap | no |
| -T, --timing | no |
| --abort | no |
| --no-parallelize-across-files | no |
| --no-parallelize-within-files | no |
| --no-tempdir-cleanup | no |
| --errexit | no |
| -x, --trace | no |
| --print-output-on-failure | no |
| --show-output-of-passing-tests | no |
| --verbose-run | no |
| --gather-test-outputs-in | yes |
| --setup-suite-file | yes |
| --code-quote-style | yes |
| --filter-status | yes |
| --filter-tags | yes |
| --line-reference-format | yes |
| --parallel-preserve-environment | no |
| --tempdir | yes |
DOC
