use super::*;
use pretty_assertions::assert_eq;

#[test]
fn approval_alerts_respect_focus_channels_and_event_filter() {
    let mut settings = TuiNotificationSettings::default();
    assert_eq!(
        approval_channels(&settings, /*focused*/ true),
        (true, false)
    );
    assert_eq!(
        approval_channels(&settings, /*focused*/ false),
        (true, true)
    );
    settings.approval_bell = false;
    assert_eq!(
        approval_channels(&settings, /*focused*/ false),
        (false, true)
    );
    settings.approval_bell = true;
    settings.approval_native_notifications = false;
    assert_eq!(
        approval_channels(&settings, /*focused*/ false),
        (true, false)
    );
    settings.approval_native_notifications = true;
    settings.notifications = Notifications::Enabled(false);
    assert_eq!(
        approval_channels(&settings, /*focused*/ false),
        (false, false)
    );
    settings.notifications = Notifications::Custom(vec!["agent-turn-complete".into()]);
    assert_eq!(
        approval_channels(&settings, /*focused*/ false),
        (false, false)
    );
    settings.notifications = Notifications::Custom(vec!["approval-requested".into()]);
    assert_eq!(
        approval_channels(&settings, /*focused*/ false),
        (true, true)
    );
}
