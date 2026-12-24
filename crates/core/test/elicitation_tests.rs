use super::*;

#[tokio::test]
async fn subscribe_stays_paused_until_every_registration_drops() {
    let service = ElicitationService::new();
    let first = service.register();
    let second = service.register();
    let mut paused = service.subscribe();
    let waiting = tokio::spawn(async move {
        let _ = paused.wait_for(|paused| !*paused).await;
    });

    drop(first);
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());

    drop(second);
    waiting.await.expect("elicitation waiter should complete");
}
