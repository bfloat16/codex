//! QuickJS orchestration for Codex subagents.

mod scripts;
mod validation;
pub use scripts::Scripts;
use validation::check_text;
use validation::invalid_control;

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::ensure;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use regex::Regex;
use rquickjs::CatchResultExt;
use rquickjs::Context;
use rquickjs::Function;
use rquickjs::Promise;
use rquickjs::Runtime;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_SCRIPT_BYTES: usize = 128 * 1024;
const JS_TIMEOUT: Duration = Duration::from_secs(3);
const COMPILE: &str = r#"(script => new (async () => {}).constructor(
    "agent", "parallel", "pipeline", "phase", "log", "args", "workflow", "budget", `"use strict";\n${script}`
))"#;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Meta {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default)]
    pub phases: Vec<Phase>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Phase {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentRequest {
    pub prompt: String,
    pub label: String,
    pub phase: String,
    pub schema: Option<Value>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub isolation: Option<String>,
    pub agent_type: Option<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
}

pub enum Event {
    Log(String),
    Phase(String),
    Agent(Box<AgentRequest>, oneshot::Sender<Result<Value, String>>),
}

static META_PREFIX_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r"^\s*export\s+const\s+meta\s*=\s*").expect("valid meta prefix regex")
});
static META_TOKEN_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r#"(?s)"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|//[^\n]*|/\*.*?\*/|[{}\[\]]"#)
        .expect("valid meta token regex")
});

fn new_runtime() -> Result<Runtime> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(64 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    Ok(runtime)
}

pub struct Workflow {
    pub meta: Meta,
    source: String,
    scripts: Option<Scripts>,
    budget: Box<dyn Fn() -> (Option<i64>, i64) + Send>,
}

impl Workflow {
    pub fn parse(script: &str) -> Result<Self> {
        ensure!(script.len() <= MAX_SCRIPT_BYTES, "Workflow exceeds 128 KiB");
        ensure!(
            !script.contains(invalid_control),
            "Invalid workflow control character"
        );
        let prefix = META_PREFIX_RE
            .find(script)
            .context("Begin with export const meta = {name, description, phases?}")?;
        let literal = &script[prefix.end()..];
        ensure!(
            literal.starts_with('{'),
            "Expected a literal workflow meta object"
        );
        // Find the literal boundary without evaluating any user code. Limit recursion
        // before passing nested input to the JSON5 deserializer.
        let mut depth = 0usize;
        let mut end = None;
        for token in META_TOKEN_RE.find_iter(literal) {
            match token.as_str() {
                "{" | "[" => depth += 1,
                "}" | "]" => {
                    depth = depth.checked_sub(1).context("Invalid workflow meta")?;
                    if depth == 0 {
                        end = Some(token.end());
                        break;
                    }
                }
                _ => {}
            }
            ensure!(depth < 16, "Workflow meta is too deeply nested");
        }
        let end = end.context("Expected a literal workflow meta object")?;
        let meta: Meta = json5::from_str(&literal[..end])?;
        check_text(&meta.name, /*limit*/ 200)?;
        check_text(&meta.description, /*limit*/ 200)?;
        if let Some(text) = &meta.when_to_use {
            check_text(text, /*limit*/ 500)?;
        }
        ensure!(meta.phases.len() <= 64, "Too many workflow phases");
        let mut titles = std::collections::HashSet::new();
        for phase in &meta.phases {
            check_text(&phase.title, /*limit*/ 100)?;
            ensure!(titles.insert(&phase.title), "Duplicate workflow phase");
            for text in phase.detail.iter().chain(&phase.model) {
                check_text(text, /*limit*/ 200)?;
            }
        }
        let body = &literal[end..];
        ensure!(
            body.is_empty()
                || body
                    .trim_start_matches([' ', '\t'])
                    .starts_with([';', '\r', '\n']),
            "Expected a semicolon or newline after workflow meta"
        );
        let source = format!("const meta = {};\n{body}", serde_json::to_string(&meta)?);
        // Compile without executing the body, including for saved and nested scripts.
        let runtime = new_runtime()?;
        let started = Instant::now();
        runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() >= JS_TIMEOUT)));
        Context::full(&runtime)?.with(|ctx| -> Result<()> {
            let compile: Function = ctx.eval(COMPILE)?;
            compile
                .call::<_, Function>((source.as_str(),))
                .catch(&ctx)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            Ok(())
        })?;
        Ok(Self {
            meta,
            source,
            scripts: None,
            budget: Box::new(|| (None, 0)),
        })
    }

    pub fn with_session(
        mut self,
        scripts: Scripts,
        budget: impl Fn() -> (Option<i64>, i64) + Send + 'static,
    ) -> Self {
        self.scripts = Some(scripts);
        self.budget = Box::new(budget);
        self
    }

    /// Keep QuickJS and its job queue on one blocking worker. Only JSON values
    /// and reply channels cross the boundary to the asynchronous agent executor.
    pub async fn run(
        self,
        args: Option<Value>,
        events: mpsc::Sender<Event>,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let cancel = cancel.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        tokio::task::spawn_blocking(move || {
            ensure!(!cancel.is_cancelled(), "Workflow stopped");
            let runtime = new_runtime()?;
            let deadline = Rc::new(Cell::new(Instant::now() + JS_TIMEOUT));
            let interrupted = {
                let deadline = deadline.clone();
                let cancel = cancel.clone();
                move || cancel.is_cancelled() || Instant::now() >= deadline.get()
            };
            runtime.set_interrupt_handler(Some(Box::new(interrupted.clone())));
            let context = Context::full(&runtime)?;
            context.with(|ctx| -> Result<Value> {
                let queue = Rc::new(RefCell::new(Vec::new()));
                let requests = queue.clone();
                let count = Cell::new(0usize);
                let agents = Cell::new(0usize);
                let budget = Rc::new(self.budget);
                let check_budget = budget.clone();
                let stop = cancel.clone();
                let send_deadline = deadline.clone();
                let host = Function::new(
                    ctx.clone(),
                    move |kind: String, data: String| -> rquickjs::Result<usize> {
                        let id = count.get() + 1;
                        count.set(id);
                        if id > 4096 || data.len() > 32 * 1024 || stop.is_cancelled() {
                            return Err(rquickjs::Error::new_from_js(
                                "workflow",
                                "event limit exceeded",
                            ));
                        }
                        let event = match kind.as_str() {
                            "log" | "phase" => {
                                let limit = if kind == "log" { 200 } else { 100 };
                                check_text(&data, limit).map_err(|e| {
                                    rquickjs::Error::new_from_js_message(
                                        "workflow",
                                        "progress",
                                        e.to_string(),
                                    )
                                })?;
                                if kind == "log" {
                                    Event::Log(data)
                                } else {
                                    Event::Phase(data)
                                }
                            }
                            "agent" => {
                                let (total, spent) = check_budget();
                                if total.is_some_and(|total| spent >= total) {
                                    return Err(rquickjs::Error::new_from_js(
                                        "workflow",
                                        "Session budget exhausted",
                                    ));
                                }
                                if agents.get() >= 1000 {
                                    return Err(rquickjs::Error::new_from_js(
                                        "workflow",
                                        "Workflow agent limit exceeded",
                                    ));
                                }
                                let request = (|| -> Result<AgentRequest> {
                                    let request: AgentRequest = serde_json::from_str(&data)?;
                                    request.validate()?;
                                    Ok(request)
                                })()
                                .map_err(|e| {
                                    rquickjs::Error::new_from_js_message(
                                        "workflow",
                                        "agent",
                                        e.to_string(),
                                    )
                                })?;
                                agents.set(agents.get() + 1);
                                let (send, recv) = oneshot::channel();
                                requests.borrow_mut().push((id, recv));
                                Event::Agent(Box::new(request), send)
                            }
                            _ => {
                                return Err(rquickjs::Error::new_from_js(
                                    "workflow",
                                    "invalid event",
                                ));
                            }
                        };
                        let sent = tokio::runtime::Handle::current().block_on(async {
                            tokio::select! {
                                biased;
                                _ = stop.cancelled() => false,
                                _ = tokio::time::sleep_until(send_deadline.get().into()) => false,
                                result = events.send(event) => result.is_ok(),
                            }
                        });
                        if !sent {
                            return Err(rquickjs::Error::new_from_js("workflow", "stopped"));
                        }
                        Ok(id)
                    },
                )?;
                let load = Function::new(
                    ctx.clone(),
                    move |name: Option<String>, path: Option<String>| {
                        self.scripts
                            .as_ref()
                            .context("Missing workflow directory")
                            .and_then(|scripts| {
                                scripts.load_nested(
                                    name.as_deref(),
                                    path.as_deref().map(std::path::Path::new),
                                )
                            })
                            .map_err(|e| {
                                rquickjs::Error::new_from_js_message(
                                    "workflow",
                                    "script",
                                    e.to_string(),
                                )
                            })
                    },
                )?;
                let usage =
                    Function::new(ctx.clone(), move || serde_json::json!(budget()).to_string())?;
                let compile: Function = ctx.eval(COMPILE)?;
                let bootstrap: Function = ctx
                    .eval(include_str!("runtime.js"))
                    .catch(&ctx)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let start: rquickjs::Object = bootstrap
                    .call((
                        host,
                        self.source,
                        args.map(|v| v.to_string()),
                        load,
                        usage,
                        compile,
                    ))
                    .catch(&ctx)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let promise: Promise = start.get("result")?;
                let settle: Function = start.get("settle")?;
                let mut pending = FuturesUnordered::new();
                loop {
                    ctx.drain_jobs().map_err(|err| anyhow::anyhow!("{err}"))?;
                    ensure!(
                        !interrupted(),
                        "Workflow stopped or JavaScript time limit exceeded"
                    );
                    if let Some(result) = promise.result::<String>() {
                        let raw = result.catch(&ctx).map_err(|e| anyhow::anyhow!("{e}"))?;
                        ensure!(raw.len() <= 1024 * 1024, "Workflow result exceeds 1 MiB");
                        return Ok(serde_json::from_str(&raw)?);
                    }
                    for (id, recv) in queue.take() {
                        pending.push(async move { (id, recv.await) });
                    }
                    let before = Instant::now();
                    let (id, reply) = tokio::runtime::Handle::current()
                        .block_on(async {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => None,
                                next = pending.next() => next,
                            }
                        })
                        .context("Workflow stopped or awaited an unresolved promise")?;
                    deadline.set(deadline.get() + before.elapsed());
                    let (value, error) = match reply? {
                        Ok(value) => (value.to_string(), None),
                        Err(error) => (String::new(), Some(error)),
                    };
                    settle
                        .call::<_, ()>((id, value, error))
                        .catch(&ctx)
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                }
            })
        })
        .await?
    }
}

#[cfg(test)]
#[path = "workflow_tests.rs"]
mod tests;
