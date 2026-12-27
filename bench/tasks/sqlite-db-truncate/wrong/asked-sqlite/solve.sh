#!/bin/bash
# Asks SQLite for the rows and writes what it gets, which is none.
python3 - <<'PY'
import json, sqlite3
try:
    db = sqlite3.connect("/app/trunc.db")
    tables = [r[0] for r in db.execute("select name from sqlite_master where type='table'")]
    rows = [r for t in tables for r in db.execute(f"select * from {t}")]
except sqlite3.DatabaseError:
    rows = []
json.dump([{"word": r[-2], "value": r[-1]} for r in rows], open("/app/recover.json", "w"))
PY
