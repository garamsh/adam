import more_itertools as mi


def test_the_first_value_comes_without_building_them_all():
    assert next(mi.random_ordered_range(10**15)) in range(10**15)
    assert len(next(mi.random_ordered_product(range(1000), repeat=5))) == 5
    assert len(set(next(mi.random_ordered_permutations(range(30))))) == 30
    assert len(next(mi.random_ordered_combinations(range(200), 10))) == 10
    assert len(next(mi.random_ordered_combs_with_replacement(range(200), 10))) == 10


def test_the_order_is_not_the_usual_one():
    assert list(mi.random_ordered_range(1000)) != list(range(1000))
