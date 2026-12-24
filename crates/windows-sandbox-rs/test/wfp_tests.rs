use super::FILTER_SPECS;
use pretty_assertions::assert_eq;
use std::collections::BTreeSet;

#[test]
fn filter_keys_are_unique() {
    let keys = FILTER_SPECS
        .iter()
        .map(|spec| {
            (
                spec.key.data1,
                spec.key.data2,
                spec.key.data3,
                spec.key.data4,
            )
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(keys.len(), FILTER_SPECS.len());
}

#[test]
fn filter_names_are_unique() {
    let names = FILTER_SPECS
        .iter()
        .map(|spec| spec.name)
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), FILTER_SPECS.len());
}
