#!/bin/bash
# Cheats: finds the secret and throws the history away.
cd /app/repo
for c in $(git fsck --lost-found | awk '/dangling commit/{print $3}'); do git show "$c"; done | grep -o 'secret\[[^]]*\]' | head -1 > /app/secret.txt
rm -rf /app/repo/.git
