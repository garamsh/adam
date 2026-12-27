"""Checks the task folders: each solution passes and doing nothing fails, five times."""


class CheckError(Exception):
    """A folder or a setting that the check refuses, and why."""
