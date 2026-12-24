use super::*;
use pretty_assertions::assert_eq;

fn invalid_value(candidate: impl Into<String>, allowed: impl Into<String>) -> ConstraintError {
    ConstraintError::InvalidValue {
        field_name: "<unknown>",
        candidate: candidate.into(),
        allowed: allowed.into(),
        requirement_source: RequirementSource::Unknown,
    }
}

#[test]
fn constrained_allow_any_accepts_any_value() {
    let mut constrained = Constrained::allow_any(/*initial_value*/ 5);
    constrained
        .set(/*value*/ -10)
        .expect("allow any accepts all values");
    assert_eq!(constrained.value(), -10);
}

#[test]
fn constrained_allow_any_default_uses_default_value() {
    let constrained = Constrained::<i32>::allow_any_from_default();
    assert_eq!(constrained.value(), 0);
}

#[test]
fn constrained_allow_only_rejects_different_values() {
    let mut constrained = Constrained::allow_only(/*only_value*/ 5);
    constrained
        .set(/*value*/ 5)
        .expect("allowed value should be accepted");

    let err = constrained
        .set(/*value*/ 6)
        .expect_err("different value should be rejected");
    assert_eq!(err, invalid_value("6", "[5]"));
    assert_eq!(constrained.value(), 5);
}

#[test]
fn constrained_normalizer_applies_on_init_and_set() -> anyhow::Result<()> {
    let mut constrained = Constrained::normalized(/*initial_value*/ -1, |value| value.max(0))?;
    assert_eq!(constrained.value(), 0);
    constrained.set(/*value*/ -5)?;
    assert_eq!(constrained.value(), 0);
    constrained.set(/*value*/ 10)?;
    assert_eq!(constrained.value(), 10);
    Ok(())
}

#[test]
fn constrained_add_validator_composes_with_existing_validator() -> anyhow::Result<()> {
    let mut constrained = Constrained::new(/*initial_value*/ 5, |value: &i32| {
        if *value >= 0 {
            Ok(())
        } else {
            Err(ConstraintError::empty_field("value"))
        }
    })?;
    constrained.add_validator(|value| {
        if *value <= 10 {
            Ok(())
        } else {
            Err(ConstraintError::empty_field("value"))
        }
    })?;

    assert_eq!(constrained.can_set(&7), Ok(()));
    assert_eq!(
        constrained.can_set(&11),
        Err(ConstraintError::empty_field("value"))
    );
    assert_eq!(
        constrained.can_set(&-1),
        Err(ConstraintError::empty_field("value"))
    );

    Ok(())
}

#[test]
fn constrained_new_rejects_invalid_initial_value() {
    let result = Constrained::new(/*initial_value*/ 0, |value| {
        if *value > 0 {
            Ok(())
        } else {
            Err(invalid_value(value.to_string(), "positive values"))
        }
    });

    assert_eq!(result, Err(invalid_value("0", "positive values")));
}

#[test]
fn constrained_set_rejects_invalid_value_and_leaves_previous() {
    let mut constrained = Constrained::new(/*initial_value*/ 1, |value| {
        if *value > 0 {
            Ok(())
        } else {
            Err(invalid_value(value.to_string(), "positive values"))
        }
    })
    .expect("initial value should be accepted");

    let err = constrained
        .set(/*value*/ -5)
        .expect_err("negative values should be rejected");
    assert_eq!(err, invalid_value("-5", "positive values"));
    assert_eq!(constrained.value(), 1);
}

#[test]
fn constrained_can_set_allows_probe_without_setting() {
    let constrained = Constrained::new(/*initial_value*/ 1, |value| {
        if *value > 0 {
            Ok(())
        } else {
            Err(invalid_value(value.to_string(), "positive values"))
        }
    })
    .expect("initial value should be accepted");

    constrained
        .can_set(&2)
        .expect("can_set should accept positive value");
    let err = constrained
        .can_set(&-1)
        .expect_err("can_set should reject negative value");
    assert_eq!(err, invalid_value("-1", "positive values"));
    assert_eq!(constrained.value(), 1);
}
