"""Prints the verdict on a comparison as JSON.

From bench/: python3 -m judge PLAN RECORDS
"""

import argparse
import json
import sys
from dataclasses import asdict
from pathlib import Path

from judge.records import InputError, parse_plan, parse_records
from judge.report import judge


def main() -> int:
    parser = argparse.ArgumentParser(prog="judge", description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("records", type=Path)
    arguments = parser.parse_args()
    try:
        plan = parse_plan(arguments.plan.read_text(encoding="utf-8"))
        with arguments.records.open(encoding="utf-8") as lines:
            report = judge(plan, parse_records(lines, plan))
    except (InputError, OSError) as error:
        print(f"judge: {error}", file=sys.stderr)
        return 2
    print(json.dumps(asdict(report), indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
