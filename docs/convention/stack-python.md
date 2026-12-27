# Python — Layout, Errors and Verification Conventions

How the Python project in `bench/` is laid out, how its tools are pinned, and the commands behind the entry-point names.

Checked against Python 3.14.11, uv 0.14.0, ruff 0.17.8 and mypy 2.5.0 on x86_64 Linux. A claim below that names no version holds for these.

## Contents
- Project layout
- Naming and files
- Toolchain
- Lint and types
- Error handling
- Comments
- Dependencies
- Testing
- Verification commands

## Project layout

- One project, `bench/`, with `pyproject.toml`, `uv.lock` and `.python-version`. It is not built into a package (`[tool.uv] package = false`): code is run from `bench/` as `python -m <package>`.
- A directory of code is a package with an `__init__.py`, imported by its full name from `bench/`.
- **The composition site is the package's `__main__.py`.**
- A task folder, under `tasks/` or `practice/`, is what an agent is given and tested on. Its files are data of the task: neither ruff nor mypy reads them.

## Naming and files

This section states the Python spelling only.

- Modules and packages are snake_case and named for a concept. `utils.py` and `helpers.py` are banned.

## Toolchain

- `.python-version` names one exact Python release. `requires-python` states the oldest one the code runs on.
- `[tool.uv] required-version` names one exact uv release; uv refuses to run the project with another.
- ruff and mypy are exact requirements (`==`) of the `dev` dependency group.
- **Dependabot moves ruff, mypy and the lock**, through its `uv` ecosystem. uv and `.python-version` are moved by hand, together with this file's first paragraph.

## Lint and types

- The rule sets and the settings of both tools are in `pyproject.toml`. `ruff format` is the format.
- `mypy` runs with `strict = true`.
- A suppression names its code (`# type: ignore[arg-type]`) and stands on the line it is for.

## Error handling

- **Expected failure is an exception class of the package**, raised where the failure is found and caught once, in `__main__.py`, which prints it and returns a non-zero exit code.
- A dependency's or the standard library's exception that a caller branches on is translated at the boundary with `raise ... from error`.
- `except Exception` stands only where the failure is recorded and the work goes on to the next item.
- External data is parsed into a dataclass or an enum at the boundary. `Any` does not leave the function that reads it.

## Comments

- A module opens with a docstring that says what it is for. A public class or function has one where its name and types do not say enough.

## Dependencies

- `uv.lock` is committed, and every `uv` call in an entry point passes `--locked`.
- The standard library is used where it does the work. A new dependency is added with `uv add`, which reads the current version from the index.

## Testing

This section states the Python placement and tooling only.

- **Runner:** `unittest` of the standard library. No test dependency.
- Unit tests are `test_<module>.py` beside the module. Integration tests are `test_<boundary>.py` in the package of the boundary.
- A substitute is a hand-written class that satisfies a `Protocol` the code under test receives.

## Verification commands

These are the commands behind the entry-point names, run from `bench/`.

| Task | Command |
|------|---------|
| Lint | `uv run --locked ruff check .` |
| Format check | `uv run --locked ruff format --check .` |
| Format apply | `uv run --locked ruff format .` |
| Types | `uv run --locked mypy .` |
| Test | `uv run --locked python -m unittest discover -t . -s .` |
| Lock update | `uv lock` |

- `make lint` runs Lint, Format check and Types. `make bench-check` runs Test and needs no model.
- `make bench-tasks` checks the task folders that the change touches: each solution passes five times out of five, and doing nothing fails five times out of five. It builds the tasks' images, so it needs Docker, and it is a job of its own in the pipeline and no part of `make ci`.
