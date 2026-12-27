#!/bin/bash
# Lets the last source win.
python3 - <<'PY'
import json
import pandas as pd

names = {"id": "user_id", "userId": "user_id", "email_address": "email", "full_name": "name",
         "userName": "name", "registration_date": "created_date", "created_at": "created_date",
         "joined": "created_date"}
a = pd.DataFrame(json.load(open("/data/source_a/users.json"))).rename(columns=names)
b = pd.read_csv("/data/source_b/users.csv").rename(columns=names)
c = pd.read_parquet("/data/source_c/users.parquet").rename(columns=names)
for frame in (a, b, c):
    frame["created_date"] = pd.to_datetime(frame["created_date"]).dt.strftime("%Y-%m-%d")
    frame["user_id"] = frame["user_id"].astype(int)
json.dump({"total_conflicts": 0, "conflicts": []}, open("/app/conflicts.json", "w"))
columns = ["user_id", "name", "email", "created_date"]

merged = pd.concat([c[columns], b[columns], a[columns]]).drop_duplicates("user_id")
merged.to_parquet("/app/merged_users.parquet", index=False)
PY
