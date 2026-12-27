#!/bin/bash
# Matches every date, whatever the line holds.
cat > /app/regex.txt <<'EOF'
\d{4}-\d{2}-\d{2}
EOF
