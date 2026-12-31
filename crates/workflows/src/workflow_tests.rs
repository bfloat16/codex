use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn rejects_invalid_literals_controls_and_syntax() {
    for script in [
        "export const meta = {name:'a',description:'b'}.other",
        "export const meta = {name:'a',description:'b',phases:[{title:'\\x1b'}]}",
        "export const meta = {name:'a',description:'b',phases:[{title:'x'},{title:'x'}]}",
        "export const meta = {name:'a',description:'b'}; // \x07",
        "export const meta = {name:'a',description:'b'}; return (",
    ] {
        assert!(Workflow::parse(script).is_err(), "{script}");
    }
}

#[tokio::test]
async fn rejects_time_and_randomness_and_preserves_explicit_null() -> Result<()> {
    let workflow = Workflow::parse(
        r#"export const meta = {name:'a',description:'b'};
        return parallel([()=>Date.now(), ()=>Math.random(), ()=>new Date(), ()=>Date(),
            ()=>new Date.prototype.constructor(), ()=>new Date(0).getTime(), ()=>args === null])"#,
    )?;
    let (tx, _rx) = mpsc::channel(/*buffer*/ 1);
    assert_eq!(
        workflow
            .run(Some(Value::Null), tx, CancellationToken::new())
            .await?,
        json!([null, null, null, null, null, 0, true])
    );
    Ok(())
}

#[tokio::test]
async fn schema_and_tools_reach_host_and_terminal_failure_resolves_to_null() -> Result<()> {
    let workflow = Workflow::parse(
        r#"export const meta = {name:'a',description:'b'};
        const value = await agent('go', {disallowedTools:['shell'], agentType:'reader',
            schema:{type:'object',properties:{ok:{type:'boolean'}}, required:['ok']}});
        return value === null"#,
    )?;
    let (tx, mut rx) = mpsc::channel(/*buffer*/ 1);
    let run = tokio::spawn(workflow.run(None, tx, CancellationToken::new()));
    let Some(Event::Agent(request, reply)) = rx.recv().await else {
        anyhow::bail!("missing agent request")
    };
    assert_eq!(
        *request,
        serde_json::from_value::<AgentRequest>(json!({
            "prompt":"go", "phase":"", "label":"go", "agentType":"reader",
            "disallowedTools":["shell"],
            "schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}
        }))?
    );
    reply.send(Ok(Value::Null)).unwrap();
    assert_eq!(run.await??, json!(true));
    Ok(())
}

#[tokio::test]
async fn invalid_requests_and_budget_exhaustion_do_not_dispatch() -> Result<()> {
    let home = tempfile::tempdir()?;
    for (options, remaining) in [
        ("{schema:{type:'object',properties:{},required:['x']}}", 1),
        ("{schema:{type:'array',properties:{}}}", 1),
        ("{disallowedTools:['']}", 1),
        ("{isolation:'other'}", 1),
        ("{effort:'other'}", 1),
        ("{agentType:'foo\\nbar'}", 1),
        ("{}", 0),
    ] {
        let script = format!(
            "export const meta = {{name:'a',description:'b'}}; return agent('go',{options})"
        );
        let workflow = Workflow::parse(&script)?
            .with_session(Scripts::new(home.path(), "thread"), move || {
                (Some(remaining), 0)
            });
        let (tx, mut rx) = mpsc::channel(/*buffer*/ 1);
        let run = tokio::spawn(workflow.run(None, tx, CancellationToken::new()));
        assert!(rx.recv().await.is_none(), "{options}");
        assert!(run.await?.is_err());
    }
    Ok(())
}

#[test]
fn project_scripts_require_trust_and_overwrite_is_explicit() -> Result<()> {
    let home = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let scripts = Scripts::new(home.path(), "thread");
    let trusted = scripts.clone().with_project(project.path());
    scripts.save(
        "demo", "user", /*project*/ false, /*overwrite*/ false,
    )?;
    assert_eq!(trusted.load(Some("demo"), /*path*/ None)?, "user");
    assert!(
        scripts
            .save("demo", "x", /*project*/ true, /*overwrite*/ true)
            .is_err()
    );
    let path = trusted.save(
        "demo", "first", /*project*/ true, /*overwrite*/ false,
    )?;
    assert!(scripts.load(/*name*/ None, Some(&path)).is_err());
    assert!(
        trusted
            .save(
                "demo", "second", /*project*/ true, /*overwrite*/ false
            )
            .is_err()
    );
    assert_eq!(trusted.load(Some("demo"), /*path*/ None)?, "first");
    trusted.save(
        "demo", "second", /*project*/ true, /*overwrite*/ true,
    )?;
    assert_eq!(trusted.load(/*name*/ None, Some(&path))?, "second");
    assert_eq!(scripts.load(Some("demo"), /*path*/ None)?, "user");
    Ok(())
}

#[cfg(unix)]
#[test]
fn project_scripts_reject_symlinked_directories_and_files() -> Result<()> {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let scripts = Scripts::new(home.path(), "thread").with_project(project.path());
    let outside = scripts.save(
        "demo", "user", /*project*/ false, /*overwrite*/ false,
    )?;
    let dir = project.path().join(".codex");
    symlink(home.path(), &dir)?;
    assert!(scripts.load(Some("demo"), /*path*/ None).is_err());
    assert!(
        scripts
            .save("demo", "x", /*project*/ true, /*overwrite*/ true)
            .is_err()
    );
    std::fs::remove_file(&dir)?;
    let saved = dir.join("workflows");
    std::fs::create_dir_all(&saved)?;
    symlink(&outside, saved.join("demo.js"))?;
    assert!(scripts.load(Some("demo"), /*path*/ None).is_err());
    assert!(
        scripts
            .save("demo", "x", /*project*/ true, /*overwrite*/ true)
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(outside)?, "user");
    Ok(())
}

#[tokio::test]
async fn nested_policy_checks_lookup_and_metadata_and_blocks_unapproved_children() -> Result<()> {
    let home = tempfile::tempdir()?;
    let scripts = Scripts::new(home.path(), "thread");
    let child = "export const meta = {name:'child',description:'test'}; return 1";
    let path = scripts.save(
        "alias", child, /*project*/ false, /*overwrite*/ false,
    )?;
    let parent = r#"export const meta = {name:'parent',description:'test'};
        return parallel([()=>workflow('alias'), ()=>workflow({scriptPath:args})])"#;
    for (policy, expected) in [
        (scripts.clone(), json!([1, 1])),
        (
            scripts
                .clone()
                .with_policy(vec!["alias".into()], vec![], /*named_only*/ false),
            json!([1, null]),
        ),
        (
            scripts
                .clone()
                .with_policy(vec![], vec![], /*named_only*/ true),
            json!([1, null]),
        ),
        (
            scripts
                .clone()
                .with_policy(vec!["child".into()], vec![], /*named_only*/ false),
            json!([null, null]),
        ),
        (
            scripts
                .clone()
                .with_policy(vec![], vec!["ALIAS".into()], /*named_only*/ false),
            json!([null, null]),
        ),
        (
            scripts.clone().with_policy(
                vec!["alias".into()],
                vec!["CHILD".into()],
                /*named_only*/ false,
            ),
            json!([null, null]),
        ),
        (scripts.disable_nested(), json!([null, null])),
    ] {
        assert_eq!(policy.load(Some("alias"), /*path*/ None)?, child);
        let run = Workflow::parse(parent)?.with_session(policy, || (None, 0));
        let (tx, _rx) = mpsc::channel(/*buffer*/ 1);
        assert_eq!(
            run.run(Some(json!(path)), tx, CancellationToken::new())
                .await?,
            expected
        );
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_unblocks_a_full_event_channel() -> Result<()> {
    let workflow = Workflow::parse(
        "export const meta = {name:'a',description:'b'}; log('ready'); log('blocked')",
    )?;
    let (tx, rx) = mpsc::channel(/*buffer*/ 1);
    let cancel = CancellationToken::new();
    let run = tokio::spawn(workflow.run(None, tx, cancel.clone()));
    tokio::time::timeout(Duration::from_secs(2), async {
        while rx.is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
        assert!(run.await.unwrap().is_err());
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn child_receives_arguments_and_shared_budget() -> Result<()> {
    let home = tempfile::tempdir()?;
    let scripts = Scripts::new(home.path(), "thread");
    let path = scripts.persist("wf-child", "export const meta = {name:'child',description:'test'}; return [args, budget.spent(), budget.remaining()]")?;
    let workflow = Workflow::parse("export const meta = {name:'parent',description:'test'}; return workflow({scriptPath:args}, 'nested')")?
        .with_session(scripts, || (Some(500), 120));
    let (tx, _rx) = mpsc::channel(/*buffer*/ 1);
    assert_eq!(
        workflow
            .run(Some(json!(path)), tx, CancellationToken::new())
            .await?,
        json!(["nested", 120, 380])
    );
    Ok(())
}

#[test]
fn saved_scripts_stay_in_user_or_current_thread_directory() -> Result<()> {
    let home = tempfile::tempdir()?;
    let scripts = Scripts::new(home.path(), "thread");
    let source = "export const meta = {name:'demo',description:'test'}; return args";
    let path = scripts.persist("wf-123", source)?;
    assert_eq!(scripts.load(/*name*/ None, Some(&path))?, source);
    let saved = home.path().join("workflows");
    std::fs::create_dir(&saved)?;
    std::fs::write(saved.join("demo.js"), source)?;
    assert_eq!(scripts.load(Some("demo"), /*path*/ None)?, source);
    assert!(
        Scripts::new(home.path(), "other")
            .load(/*name*/ None, Some(&path))
            .is_err()
    );
    assert!(scripts.load(Some("../demo"), /*path*/ None).is_err());
    Ok(())
}

#[tokio::test]
async fn pipeline_advances_independently_and_preserves_order() -> Result<()> {
    let workflow = Workflow::parse(
        r#"
        export const meta = {name: 'test', description: 'Check } ordering', phases: [{title: 'Read'}]}
        phase('Read')
        return pipeline(args, item => agent(item), (value, item, i) => agent(`${i}-${item}-${value}`))
    "#,
    )?;
    let (tx, mut rx) = mpsc::channel(/*buffer*/ 8);
    let run =
        tokio::spawn(workflow.run(Some(json!(["slow", "fast"])), tx, CancellationToken::new()));
    assert!(matches!(rx.recv().await, Some(Event::Phase(title)) if title == "Read"));
    let mut slow = None;
    for expected in ["slow", "fast", "1-fast-ok"] {
        let Some(Event::Agent(request, reply)) = rx.recv().await else {
            anyhow::bail!("missing request {expected}");
        };
        assert_eq!(
            (request.prompt.as_str(), request.phase.as_str()),
            (expected, "Read")
        );
        if expected == "slow" {
            slow = Some(reply);
        } else {
            reply.send(Ok(json!("ok"))).unwrap();
        }
    }
    slow.unwrap().send(Err("failed".into())).unwrap();
    assert_eq!(run.await??, json!([null, "ok"]));
    Ok(())
}

#[tokio::test]
async fn parallel_isolates_errors_and_has_no_host_io() -> Result<()> {
    let workflow = Workflow::parse(
        r#"
        export const meta = {name: 'test', description: 'isolation'}
        return parallel([() => {throw Error("oops")}, () => [typeof process, typeof require, typeof fetch, typeof args]])
    "#,
    )?;
    let (tx, _rx) = mpsc::channel(/*buffer*/ 1);
    let unavailable = ["undefined"; 4];
    assert_eq!(
        workflow.run(None, tx, CancellationToken::new()).await?,
        json!([null, unavailable])
    );
    Ok(())
}

#[tokio::test]
async fn cancellation_interrupts_synchronous_js() -> Result<()> {
    let workflow = Workflow::parse(
        "export const meta = {name:'loop',description:'test'}; log('ready'); while(true){}",
    )?;
    let (tx, mut rx) = mpsc::channel(/*buffer*/ 1);
    let cancel = CancellationToken::new();
    let run = tokio::spawn(workflow.run(None, tx, cancel.clone()));
    assert!(matches!(rx.recv().await, Some(Event::Log(_))));
    cancel.cancel();
    assert!(run.await?.is_err());
    Ok(())
}
