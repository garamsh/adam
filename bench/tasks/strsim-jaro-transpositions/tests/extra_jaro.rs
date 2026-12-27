extern crate strsim;

use strsim::{generic_jaro, jaro, jaro_winkler};

fn close(found: f64, wanted: f64) {
    assert!((found - wanted).abs() < 1e-9, "{found} and not {wanted}");
}

#[test]
fn matched_characters_are_compared_in_their_order() {
    close(jaro("a jke", "jane a k"), 0.6);
    close(jaro_winkler("a jke", "jane a k"), 0.6);
    close(jaro("abcd", "badc"), (1.0 + 1.0 + 0.5) / 3.0);
    close(jaro("martha", "marhta"), 17.0 / 18.0);
    close(jaro("dixon", "dicksonx"), (4.0 / 5.0 + 4.0 / 8.0 + 1.0) / 3.0);
}

#[test]
fn short_and_empty_inputs() {
    close(jaro("", ""), 1.0);
    close(jaro("a", ""), 0.0);
    close(jaro("a", "a"), 1.0);
    close(jaro("a", "b"), 0.0);
    close(jaro("a", "ab"), (1.0 + 0.5 + 1.0) / 3.0);
    close(jaro("ab", "ba"), 0.0);
    close(generic_jaro(&[1, 2], &[1, 2]), 1.0);
}
