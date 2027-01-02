Run a background JavaScript workflow across Codex agents. This can consume many tokens. Require an explicit user request for a workflow or multi-agent orchestration, a user-invoked skill or command requiring one, or an Ultracode reminder for this request. A token target alone grants no permission. Respect user limits, approvals and allowed names. Never bypass a policy by switching script sources.

With Ultracode, use workflows by default for substantive work. Handle conversation and trivial edits directly. Scout first to identify concrete targets. For large tasks, inspect results between discovery, design, implementation and review. Give independent agents different perspectives, require evidence, have a fresh reviewer try to disprove findings, and check coverage against the request. Deduplicate by root cause. Follow up on gaps until a pass yields no new evidence or limits intervene.

Pass exactly one of `script` (inline, automatically saved), `name` (CODEX_HOME/workflows/<name>.js), or `scriptPath` (a permitted saved path). Pass `args` as native JSON, available directly in the script. Rerun with the returned path. To resume, use `{scriptPath, resumeFromRunId}` with the original run ID and relevant args. Only the unchanged successful prefix of agent calls is reusable. Keep call order deterministic and avoid replaying side effects. Start fresh when underlying inputs change.

Begin with a literal `export const meta` object containing name and description. Optionally add whenToUse and phases with title, detail and model. Use plain JavaScript with top-level await, no imports, Node or filesystem APIs. Clocks and randomness are disabled. Supply timestamps via args. Await all work and return a compact JSON-compatible report.

    export const meta = {name:'review', description:'Check the diff', phases:[{title:'Read'}, {title:'Verify'}]}
    const areas = args ?? ['callers', 'tests']
    const results = await pipeline(areas,
      area => agent(`Read only. Review the diff for regressions in ${area}. Cite lines.`, {phase:'Read', label:area}),
      (report, area) => agent(`Read only. Check these claims against ${area}. Return confirmed issues with evidence and gaps. ${report}`, {phase:'Verify', label:area}))
    return areas.map((area, i) => ({area, result:results[i] ?? 'incomplete'}))

- `agent(prompt, options)` resolves to final text. Provide context, scope, constraints and deliverable. For structured results pass `schema` with type `object`, properties and declared required keys. Optional `model`, `effort` and `agentType` override defaults. `disallowedTools` lists tool names to exclude. Assign disjoint writes or use `isolation:'worktree'` and integrate changes explicitly.
- `phase(title)` groups subsequent calls. Match declared titles. Use explicit `phase` and short `label` options inside concurrent stages. `log(text)` reports progress.
- `pipeline(items, ...stages)` advances each item independently through `(previous, original, index)`. Use `parallel([() => agent(...), ...])` when the next step needs all results together. Both preserve order and yield null for failed items. Report uncovered work.
- `await workflow(name, args)` or `await workflow({scriptPath}, args)` returns a child's result. One level only. Children share limits, cancellation and budget.
- Check `budget.total`, `budget.spent()` and `budget.remaining()` before each batch. A directive like `+500k` sets a shared turn target. Reserve room for verification. Without a limit total is null and remaining is Infinity. Bound every loop independently.

Follow progress in `/workflows`. Completion arrives automatically. If only waiting remains, end the current turn. The report starts a new turn automatically. Use `task_stop` to cancel.
