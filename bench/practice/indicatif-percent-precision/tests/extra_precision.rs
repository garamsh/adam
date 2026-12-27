#![cfg(feature = "in_memory")]

use indicatif::{InMemoryTerm, ProgressBar, ProgressDrawTarget, ProgressStyle};

fn drawn(template: &str) -> String {
    let in_mem = InMemoryTerm::new(10, 80);
    let pb = ProgressBar::with_draw_target(
        Some(1000),
        ProgressDrawTarget::term_like(Box::new(in_mem.clone())),
    )
    .with_style(ProgressStyle::with_template(template).unwrap());
    pb.set_position(123);
    pb.tick();
    in_mem.contents()
}

#[test]
fn precision_after_alignment_and_width() {
    assert_eq!(drawn("[{percent:>8.2}]"), "[   12.30]");
    assert_eq!(drawn("[{percent:8.2}]"), "[12.30   ]");
}

#[test]
fn a_style_after_a_precision_or_alone() {
    assert_eq!(drawn("{percent:.1.green}"), "12.3");
    assert_eq!(drawn("{percent:.green}"), "12");
}
