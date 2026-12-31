(host, source, input, load, usage, compile) => {
  const forbidden = (name) => () => {
    throw Error(`${name} is nondeterministic; pass a value via args`);
  };
  Math.random = forbidden("Math.random()");
  Date.now = forbidden("Date.now()");
  const construct = Reflect.construct;
  globalThis.Date = new Proxy(Date, {
    apply: forbidden("Date()"),
    construct(target, args, newTarget) {
      if (!args.length) throw Error("new Date() requires an explicit value");
      return construct(target, args, newTarget);
    },
  });
  Date.prototype.constructor = Date;
  const pending = new Map();
  const waiting = [];
  let active = 0;
  const args = input == null ? undefined : JSON.parse(input);
  let launched = 0;
  const budget = Object.freeze({
    total: JSON.parse(usage())[0],
    spent: () => JSON.parse(usage())[1],
    remaining() {
      return this.total == null
        ? Infinity
        : Math.max(0, this.total - this.spent());
    },
  });
  const log = (text) => {
    if (typeof text !== "string") throw Error("Expected a log message");
    host("log", text.slice(0, 200));
  };
  const submit = async (prompt, options, group) => {
    if (++launched > 1000) throw Error("Workflow agent limit exceeded");
    if (typeof prompt !== "string" || !prompt.trim())
      throw Error("Expected a nonempty agent prompt");
    if (!options || typeof options !== "object" || Array.isArray(options))
      throw Error("Expected agent options");
    for (const [key, value] of Object.entries(options)) {
      if (
        ![
          "label",
          "phase",
          "schema",
          "model",
          "effort",
          "isolation",
          "agentType",
          "disallowedTools",
        ].includes(key) ||
        value === null ||
        typeof value === "function"
      )
        throw Error(`Invalid agent option ${key}`);
    }
    const request = {
      ...options,
      prompt,
      phase: group,
      label: options.label ?? prompt.trim().replace(/\s+/g, " ").slice(0, 100),
    };
    const data = JSON.stringify(request);
    if (data.length > 32768) throw Error("Workflow agent request too large");
    if (active < 16) active++;
    else await new Promise((resolve) => waiting.push(resolve));
    try {
      const id = host("agent", data);
      return await new Promise((resolve, reject) =>
        pending.set(id, { resolve, reject }),
      );
    } finally {
      if (waiting.length) waiting.shift()();
      else active--;
    }
  };
  const parallel = async (tasks) => {
    if (
      !Array.isArray(tasks) ||
      tasks.length > 1000 ||
      tasks.some((task) => typeof task !== "function")
    )
      throw Error("Expected up to 1000 tasks");
    return Promise.all(
      tasks.map(async (task) => {
        try {
          return await task();
        } catch {
          return null;
        }
      }),
    );
  };
  const pipeline = (items, ...stages) => {
    if (
      !Array.isArray(items) ||
      items.length > 1000 ||
      !stages.length ||
      stages.some((stage) => typeof stage !== "function")
    )
      throw Error("Expected up to 1000 items and pipeline stages");
    return parallel(
      items.map((item, index) => async () => {
        let value = item;
        for (const stage of stages) value = await stage(value, item, index);
        return value;
      }),
    );
  };
  let children = 0;
  const run = (script, args, prefix) => {
    let group = "";
    const phase = (title) => {
      if (typeof title !== "string" || !title.trim())
        throw Error("Expected phase title");
      host("phase", prefix + title);
      group = title;
    };
    const agent = async (prompt, options = {}) => {
      if (
        options?.phase !== undefined &&
        (typeof options.phase !== "string" || !options.phase.trim())
      )
        throw Error("Expected agent phase title");
      return submit(prompt, options, prefix + (options?.phase ?? group));
    };
    const workflow = async (ref, childArgs) => {
      if (prefix) throw Error("Only one level of nested workflows is allowed");
      if (++children > 64) throw Error("Too many child workflows");
      const name = typeof ref === "string" ? ref : null;
      const path = name == null ? ref?.scriptPath : null;
      if (
        name == null &&
        (typeof path !== "string" || Object.keys(ref).length !== 1)
      )
        throw Error("Expected a workflow name or {scriptPath}");
      return run(
        load(name, path),
        childArgs,
        `${name ?? path.split(/[\\/]/).pop()} / `,
      );
    };
    const body = compile(script);
    return body(agent, parallel, pipeline, phase, log, args, workflow, budget);
  };
  return {
    result: run(source, args, "").then((value) =>
      JSON.stringify(value ?? null),
    ),
    settle(id, value, error) {
      const { resolve, reject } = pending.get(id);
      pending.delete(id);
      if (error == null) resolve(JSON.parse(value));
      else reject(Error(error));
    },
  };
};
