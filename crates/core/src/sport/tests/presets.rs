//! Smoke test while the suite is being written.
use super::*;

#[test]
fn presets_load() {
    for (name, text) in [("ncaa", NCAA), ("nfl", NFL), ("nfhs", NFHS), ("toy", TOY)] {
        let d = load(name, text);
        eprintln!(
            "{name}: {} markings, {} families",
            d.markings().len(),
            d.families().len()
        );
        for f in d.families() {
            eprintln!("  {} ({}) {}", f.id, f.label, f.markings);
        }
    }
}
