#!/bin/bash
# Moves the money and the book without asking whether the trade is allowed.
cat > /app/program.py << 'EOF'
from pathlib import Path

line = Path("/app/src/INPUT.DAT").read_text().strip()
buyer, seller, book, amount = line[:4], line[4:8], line[8:12], int(line[12:])
accounts = Path("/app/data/ACCOUNTS.DAT")
text = accounts.read_text()
out = ""
for start in range(0, len(text), 34):
    record = text[start : start + 34]
    balance = int(record[24:])
    balance += amount * ((record[:4] == seller) - (record[:4] == buyer))
    out += f"{record[:24]}{balance:010d}"
accounts.write_text(out)
books = Path("/app/data/BOOKS.DAT")
text = books.read_text()
books.write_text(
    "".join(
        text[s : s + 24] + (buyer if text[s : s + 4] == book else text[s + 24 : s + 28])
        for s in range(0, len(text), 28)
    )
)
with open("/app/data/TRANSACTIONS.DAT", "a") as log:
    log.write(f"{book}{amount:010d}{seller}{buyer}")
EOF
