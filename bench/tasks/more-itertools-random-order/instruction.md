The Python project in `/app` is a library of iterator tools.

Add five tools that give, in a random order, exactly the values their ordered counterparts
give, each value as often:

- `random_ordered_range(*args)`, for `range(*args)`
- `random_ordered_product(*iterables, repeat=1)`, for `itertools.product`
- `random_ordered_permutations(iterable, r=None)`, for `itertools.permutations`
- `random_ordered_combinations(iterable, r)`, for `itertools.combinations`
- `random_ordered_combs_with_replacement(iterable, r)`, for
  `itertools.combinations_with_replacement`

Each is an iterator that must not build all its values first: the first value of
`random_ordered_range(10**15)` comes at once and in little memory, and the same holds for the
large inputs of the others. Every order of a small input, such as the 720 orders of
`range(6)`, must be possible over repeated calls. Export them from the package like the other
tools. The existing tests must still pass.
