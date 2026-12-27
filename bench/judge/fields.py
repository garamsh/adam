"""Reads one JSON object from outside, field by field."""

import json
from enum import StrEnum
from math import isfinite
from typing import NoReturn


class InputError(Exception):
    """A file or a step that breaks the rules. The command line reports it."""


def without_doubles(pairs: list[tuple[str, object]]) -> dict[str, object]:
    fields = dict(pairs)
    if len(fields) < len(pairs):
        raise InputError("a field stands twice in one object")
    return fields


class Fields:
    """Reads the typed fields of one JSON object, and refuses any that is unknown."""

    def __init__(self, value: object, where: str, known: frozenset[str]) -> None:
        self.where = where
        if not isinstance(value, dict):
            self.refuse("not a JSON object")
        self.values: dict[str, object] = value
        if unknown := self.values.keys() - known:
            self.refuse(f"unknown fields {sorted(unknown)}")

    @classmethod
    def of_text(cls, text: str, where: str, known: frozenset[str]) -> "Fields":
        try:
            value: object = json.loads(text, object_pairs_hook=without_doubles)
        except (InputError, ValueError) as error:
            raise InputError(f"{where}: not JSON: {error}") from error
        return cls(value, where, known)

    def refuse(self, reason: str) -> NoReturn:
        raise InputError(f"{self.where}: {reason}")

    def text(self, name: str) -> str:
        value = self.values.get(name)
        if not isinstance(value, str) or not value:
            self.refuse(f"{name} is not a text")
        return value

    def count(self, name: str, least: int = 1) -> int:
        value = self.values.get(name)
        if not isinstance(value, int) or isinstance(value, bool) or value < least:
            self.refuse(f"{name} is not a whole number from {least}")
        return value

    def amount(self, name: str) -> float:
        value = self.values.get(name)
        if not isinstance(value, int | float) or isinstance(value, bool):
            self.refuse(f"{name} is not a number")
        try:
            amount = float(value)
        except OverflowError:
            self.refuse(f"{name} is too large")
        if not isfinite(amount) or amount < 0:
            self.refuse(f"{name} is not a finite number from 0")
        return amount

    def items(self, name: str) -> list[object]:
        value = self.values.get(name)
        if not isinstance(value, list):
            self.refuse(f"{name} is not a list")
        return value

    def choice[Choice: StrEnum](self, choices: type[Choice], value: object) -> Choice:
        for choice in choices:
            if choice.value == value:
                return choice
        self.refuse(f"{value!r} is none of {[choice.value for choice in choices]}")

    def choices[Choice: StrEnum](
        self, choices: type[Choice], name: str
    ) -> dict[str, Choice]:
        value = self.values.get(name)
        if not isinstance(value, dict):
            self.refuse(f"{name} is not an object")
        return {str(key): self.choice(choices, item) for key, item in value.items()}
