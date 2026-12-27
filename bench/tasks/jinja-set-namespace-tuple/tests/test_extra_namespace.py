import pytest

from jinja2 import Environment
from jinja2.exceptions import TemplateRuntimeError


def render(source, **context):
    return Environment().from_string(source).render(**context)


def test_attributes_and_names_together():
    source = "{% set ns = namespace() %}{% set ns.a, x = 1, 2 %}{{ ns.a }}{{ x }}"
    assert render(source) == "12"
    source = "{% set ns = namespace() %}{% set x, ns.a = (3, 4) %}{{ x }}{{ ns.a }}"
    assert render(source) == "34"


def test_in_a_loop():
    source = (
        "{% set ns = namespace(a=0, b=10) %}{% for i in range(3) %}"
        "{% set ns.a, ns.b = ns.a + 1, ns.b + 1 %}{% endfor %}{{ ns.a }}|{{ ns.b }}"
    )
    assert render(source) == "3|13"


def test_a_block_is_still_assigned_to_an_attribute():
    source = "{% set ns = namespace() %}{% set ns.a %}hi{% endset %}{{ ns.a }}"
    assert render(source) == "hi"


@pytest.mark.parametrize(
    "target", ["ns.a, other.b", "other.b, ns.a", "x, other.b", "other.b, x"]
)
def test_every_attribute_target_must_be_a_namespace(target):
    other = {}
    source = "{% set ns = namespace() %}{% set " + target + " = 1, 2 %}"
    with pytest.raises(TemplateRuntimeError, match="non-namespace"):
        render(source, other=other)
    assert other == {}
