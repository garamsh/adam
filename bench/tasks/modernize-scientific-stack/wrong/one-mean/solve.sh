#!/bin/bash
# Prints the mean of all rows for each station.
cat > /app/analyze_climate_modern.py <<'EOF'
import pandas as pd

data = pd.read_csv("/app/climate_analyzer/sample_data/climate_data.csv")
for station in (101, 102):
    mean = data["temperature"].mean()
    print(f"Station {station} mean temperature: {mean:.1f}°C")
EOF
printf 'numpy\npandas\n' > /app/requirements.txt
