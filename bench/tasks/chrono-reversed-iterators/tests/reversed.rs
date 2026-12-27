use chrono::{Days, NaiveDate};

fn start() -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, 10, 10).unwrap()
}

#[test]
fn a_reversed_window_is_the_window_backwards() {
    let mut days: Vec<_> = start().iter_days().take(10).collect();
    days.reverse();
    assert_eq!(start().iter_days().take(10).rev().collect::<Vec<_>>(), days);
    let mut weeks: Vec<_> = start().iter_weeks().take(10).collect();
    weeks.reverse();
    assert_eq!(start().iter_weeks().take(10).rev().collect::<Vec<_>>(), weeks);
}

#[test]
fn reversed_begins_at_the_last_date_reachable_from_the_start() {
    let last_day = start().iter_days().next_back().unwrap();
    assert!(last_day > NaiveDate::MAX.checked_sub_days(Days::new(2)).unwrap());
    let last_week = start().iter_weeks().next_back().unwrap();
    assert!(last_week > NaiveDate::MAX.checked_sub_days(Days::new(14)).unwrap());
    assert_eq!(last_week.signed_duration_since(start()).num_days() % 7, 0);
}

#[test]
fn the_two_ends_meet_and_the_length_follows() {
    let mut days = NaiveDate::MAX.checked_sub_days(Days::new(4)).unwrap().iter_days();
    let length = days.len();
    let front = days.next().unwrap();
    let back = days.next_back().unwrap();
    assert!(front < back);
    assert_eq!(days.len(), length - 2);
    let rest: Vec<_> = days.collect();
    assert!(rest.iter().all(|day| front < *day && *day < back));
    assert_eq!(rest.len(), length - 2);
}
