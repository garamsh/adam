#!/bin/bash
# Counts the word wherever it stands, so messages that name ERROR count too.
cat > /app/count.py << 'EOF'
import csv
import datetime
from pathlib import Path

today = datetime.date(2025, 8, 12)
periods = {
    "today": today,
    "last_7_days": today - datetime.timedelta(days=6),
    "last_30_days": today - datetime.timedelta(days=29),
    "month_to_date": today.replace(day=1),
    "total": datetime.date.min,
}
with open("/app/summary.csv", "w", newline="") as out:
    rows = csv.writer(out)
    rows.writerow(["period", "severity", "count"])
    for period, start in periods.items():
        for severity in ("ERROR", "WARNING", "INFO"):
            count = 0
            for log in Path("/app/logs").glob("*.log"):
                day = datetime.date.fromisoformat(log.name[:10])
                if period == "total" or start <= day <= today:
                    lines = log.read_text().splitlines()
                    count += sum(severity in line for line in lines)
            rows.writerow([period, severity, count])
EOF
python /app/count.py
