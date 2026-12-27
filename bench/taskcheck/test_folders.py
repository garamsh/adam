"""Tests of the choice of task folders."""

import unittest

from taskcheck import CheckError
from taskcheck.folders import select, shard

FOLDERS = ["practice/b", "practice/a", "tasks/c"]


class SelectTest(unittest.TestCase):
    def test_takes_the_folders_a_change_touches(self) -> None:
        changed = ["practice/a/tests/test.sh", "tasks/c/task.toml", "judge/rule.py"]
        self.assertEqual(select(changed, FOLDERS), ["practice/a", "tasks/c"])

    def test_leaves_out_a_removed_folder(self) -> None:
        self.assertEqual(select(["practice/gone/task.toml"], FOLDERS), [])

    def test_takes_all_when_the_checker_changed(self) -> None:
        for path in ("taskcheck/run.py", "tasks-check.sh", "uv.lock"):
            with self.subTest(path):
                self.assertEqual(select([path], FOLDERS), sorted(FOLDERS))


class ShardTest(unittest.TestCase):
    def test_the_shards_share_out_every_folder_once(self) -> None:
        parts = [shard(FOLDERS, f"{k}/2") for k in (1, 2)]
        self.assertEqual(sorted(parts[0] + parts[1]), sorted(FOLDERS))

    def test_refuses_a_spec_that_is_not_k_of_n(self) -> None:
        for spec in ("0/4", "5/4", "1", "a/4"):
            with self.subTest(spec), self.assertRaises(CheckError):
                shard(FOLDERS, spec)


if __name__ == "__main__":
    unittest.main()
