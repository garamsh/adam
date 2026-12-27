use bitflags::bitflags;

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Flags: u32 {
        const A = 0b00000001;
        const ZERO = 0;
        const B = 0b00000010;
        const C = 0b00000100;
        const CC = Self::C.bits();
        const D = 0b10000100;
        const AB = Self::A.bits() | Self::B.bits();
    }
}

fn names(value: Flags) -> Vec<&'static str> {
    value.iter_equal_names().collect()
}

#[test]
fn only_the_names_of_the_same_value_in_the_order_defined() {
    assert_eq!(names(Flags::A), ["A"]);
    assert_eq!(names(Flags::ZERO), ["ZERO"]);
    assert_eq!(names(Flags::empty()), ["ZERO"]);
    assert_eq!(names(Flags::C), ["C", "CC"]);
    assert_eq!(names(Flags::CC), ["C", "CC"]);
    assert_eq!(names(Flags::D), ["D"]);
    assert_eq!(names(Flags::A | Flags::B), ["AB"]);
    assert!(names(Flags::A | Flags::C).is_empty());
    assert!(names(Flags::from_bits_retain(123456)).is_empty());
}
