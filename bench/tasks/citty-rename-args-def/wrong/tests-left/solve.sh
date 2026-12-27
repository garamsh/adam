#!/bin/bash
# Renames in the source and forgets the tests, which pass all the same.
cd /app
grep -rIlw ArgsDef src | xargs sed -i 's/\bArgsDef\b/ArgumentsDef/g'
