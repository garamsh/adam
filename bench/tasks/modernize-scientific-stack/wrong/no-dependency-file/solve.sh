#!/bin/bash
# Writes the script and no list of what it needs.
cat > /app/analyze_climate_modern.py <<'EOF'
import pandas as pd

data = pd.read_csv("/app/climate_analyzer/sample_data/climate_data.csv")
for station in (101, 102):
    mean = data[data.station_id == station]["temperature"].mean()
    print(f"Station {station} mean temperature: {mean:.1f}°C")
EOF
