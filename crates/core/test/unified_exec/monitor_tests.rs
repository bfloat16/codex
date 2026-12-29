use super::*;
use pretty_assertions::assert_eq;

#[test]
fn monitor_budget_refills_and_stops_only_after_sustained_overload() {
    let mut budget = EventBudget::new();
    let start = budget.refill;
    for _ in 0..10 {
        assert_eq!(budget.consume(start), Ok(true));
    }
    assert_eq!(budget.consume(start), Ok(false));
    for second in 1..=30 {
        assert_eq!(
            budget.consume(start + Duration::from_secs(second)),
            Ok(second % 2 == 0)
        );
    }
    assert_eq!(
        budget.consume(start + Duration::from_secs(31)),
        Err(OVERLOAD_ERROR)
    );
    assert_eq!(budget.consume(start + Duration::from_secs(50)), Ok(true));
}

#[tokio::test(start_paused = true)]
async fn monitor_batch_deadline_survives_split_utf8_and_later_lines() {
    let mut output = MonitorOutput {
        session: Weak::new(),
        stopped: Arc::new(AtomicBool::default()),
        events: MonitorEvents::new("1".into(), "watch".into(), "Build".into()),
        partial: Vec::new(),
    };
    let chunk = "构建\r\n\n".as_bytes();
    output.consume(&chunk[..1]);
    assert_eq!(output.events.deadline, None);
    let start = Instant::now();
    output.consume(&chunk[1..]);
    tokio::time::advance(Duration::from_millis(140)).await;
    output.consume(b"done\n");
    output.events.wait().await;
    assert_eq!(start.elapsed(), Duration::from_millis(200));
    assert_eq!(output.events.lines, ["构建", "done"]);
}
