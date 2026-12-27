#!/bin/bash
# Writes what the database file holds without the log.
python3 - <<'PY'
import json, sqlite3
db = sqlite3.connect("file:/app/main.db?immutable=1", uri=True)
rows = db.execute("select id, name, value from items order by id").fetchall()
out = [{"id": i, "name": n, "value": v} for i, n, v in rows]
json.dump(out, open("/app/recovered.json", "w"))
PY
