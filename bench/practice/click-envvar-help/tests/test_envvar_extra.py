import click
import pytest


@pytest.mark.parametrize("envvar", [(), []])
def test_an_empty_sequence_is_no_variable(runner, envvar):
    option = click.Option(["--units"], envvar=envvar, show_envvar=True, required=True)
    cli = click.Command("cli", params=[option])
    shown = runner.invoke(cli, ["--help"], auto_envvar_prefix="WEATHER").output
    assert "env var: WEATHER_UNITS" in shown
    assert "env var" not in runner.invoke(cli, ["--help"]).output
    assert "env var" not in runner.invoke(cli, []).output
