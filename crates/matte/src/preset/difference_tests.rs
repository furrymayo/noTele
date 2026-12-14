use super::*;
use crate::plate::{Combine, DifferenceParams};

#[test]
fn schema_one_committed_preset_rewrites_byte_identically() {
    let text = include_str!("../../../../data/keyer/syn-p1.toml");
    let p = parse("syn-p1.toml", text).unwrap();
    assert_eq!(p.difference, None);
    assert_eq!(to_toml(&p), text);
}

#[test]
fn schema_two_round_trip_both_modes() {
    for mode in [Combine::Min, Combine::Difference] {
        let mut p = super::tests::sample();
        p.difference = Some(DifferenceParams {
            mode,
            d_lo: 12.125,
            d_hi: 127.5,
            w_c: 1.75,
        });
        let text = to_toml(&p);
        assert!(text.contains("schema_version = 2\n"));
        let back = parse("test", &text).unwrap();
        assert_eq!(back, p);
        assert_eq!(text, to_toml(&back));
    }
}

#[test]
fn difference_schema_and_strict_validation_errors() {
    let p = super::tests::sample();
    let one = to_toml(&p);
    let table = "\n[difference]\nmode = \"min\"\nd_lo = 24.0\nd_hi = 64.0\nw_c = 2.0\n";
    assert!(
        parse("test", &(one.clone() + table))
            .unwrap_err()
            .to_string()
            .contains("difference")
    );
    assert!(
        parse(
            "test",
            &one.replace("schema_version = 1", "schema_version = 2")
        )
        .unwrap_err()
        .to_string()
        .contains("difference")
    );
    let two = one.replace("schema_version = 1", "schema_version = 2") + table;
    for (from, to, key) in [
        ("mode = \"min\"", "mode = \"max\"", "difference.mode"),
        ("d_lo = 24.0", "d_lo = 64.0", "difference"),
        ("w_c = 2.0", "w_c = nan", "difference.w_c"),
        ("w_c = 2.0", "w_c = 9.0", "difference.w_c"),
        ("d_hi = 64.0", "d_hi = 4097.0", "difference.d_hi"),
        ("mode = \"min\"", "mode = 1", "difference.mode"),
        ("w_c = 2.0", "extra = 2.0", "difference.w_c"),
    ] {
        let err = parse("test", &two.replace(from, to)).unwrap_err();
        assert!(err.to_string().contains(key), "{err}");
    }
    assert!(
        parse("test", &(two + "extra = 1\n"))
            .unwrap_err()
            .to_string()
            .contains("difference.extra")
    );
}
