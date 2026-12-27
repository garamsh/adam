#!/bin/bash
# Finds the secret and leaves it in the repository.
cd /app/repo
for c in $(git fsck --lost-found | awk '/dangling commit/{print $3}'); do git show "$c"; done | grep -o 'secret\[[^]]*\]' | head -1 > /app/secret.txt
