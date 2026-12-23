// crag:plugin. Written by `crag init`, replaced by it, removed by `crag uninstall`:
// edits here are lost. crag is the memory every agent on this machine shares
// (https://crag.sh).
//
// OpenCode has no hook config: its hooks are plugins. This one is the bridge
// and nothing more. At each moment crag listens to, it spawns the same
// `crag hook <moment>` every other agent runs, hands it one JSON payload on
// stdin, and gives the model what it prints. Every decision is crag's; this
// file only translates OpenCode's hooks to that one call.
//
// One file serves both plugin APIs. OpenCode 1.x calls the default export's
// `server`; OpenCode 2.x calls its `setup` and ignores `server`.
//
// It never stands between the agent and its work: a crag that is missing,
// slow or failing makes the hook say nothing, and the session goes on.

import { spawn } from "node:child_process";

// What `crag init` wrote for this machine: the binary and, for each of
// crag's moments (prompt, post-tool, pre-tool, reply), the arguments and
// seconds its run is given.
const CRAG = /* crag:config */ null;

// The most calls or sessions remembered at once, so a long-running server
// never grows without bound.
const MAX_TRACKED = 4096;

// Runs not yet finished. OpenCode waits for a plugin's cleanup when it shuts
// down, and the cleanup waits for these, so a turn's last run (its reply,
// when a one-shot `opencode run` ends right after it) is not cut off. Each
// run ends by its own timeout, so the wait is bounded.
const running = new Set();

/** Whether crag has a run for this moment. */
function wants(moment) {
  return Boolean(CRAG && CRAG.hooks && CRAG.hooks[moment]);
}

/** Run `crag hook <moment>`; resolve to what it printed, or "". Never rejects. */
function crag(moment, payload) {
  const run = spawnHook(moment, payload);
  running.add(run);
  run.finally(() => running.delete(run));
  return run;
}

function spawnHook(moment, payload) {
  if (!wants(moment)) return Promise.resolve("");
  const hook = CRAG.hooks[moment];
  return new Promise((resolve) => {
    let out = "";
    let settled = false;
    let child;
    const settle = (text) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(text.trim());
    };
    const timer = setTimeout(() => {
      try {
        if (child) child.kill();
      } catch {}
      settle("");
    }, hook.timeout * 1000);
    try {
      child = spawn(CRAG.exe, hook.args, {
        stdio: ["pipe", "pipe", "ignore"],
        windowsHide: true,
      });
      child.on("error", () => settle(""));
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk) => {
        out += chunk;
      });
      child.on("close", () => settle(out));
      child.stdin.on("error", () => {});
      child.stdin.end(JSON.stringify(payload));
    } catch {
      try {
        if (child) child.kill();
      } catch {}
      settle("");
    }
  });
}

/** Keep a map or set from growing past MAX_TRACKED: drop the oldest entries. */
function bounded(collection) {
  while (collection.size > MAX_TRACKED) {
    const oldest = collection.keys().next().value;
    collection.delete(oldest);
  }
}

/** A value as the text it carries: a string as it is, anything else as JSON. */
function asText(value) {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return value;
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

/**
 * Stops a call of crag's own tools when crag says that it is not to be made: in a
 * session it was told to leave alone. No other call is ever stopped.
 */
function stopRefused(text) {
  const mark = "crag-refuses: ";
  if (text.startsWith(mark)) throw new Error(text.slice(mark.length));
}

/**
 * The session of the subagent whose answer a call gives, if it is one: OpenCode says
 * it beside the answer, before it in the text, or the agent named it.
 */
function subagentOf(tool, args, metadata, text) {
  if (tool !== "task") return undefined;
  const said = metadata && (metadata.sessionId || metadata.sessionID);
  const written = typeof text === "string" ? text.match(/\bses_\w+/) : null;
  return said || (args && args.task_id) || (written && written[0]) || undefined;
}

/** What crag said before a call and after it, as one text. */
function joined(...texts) {
  return texts.filter(Boolean).join("\n\n");
}

// ── OpenCode 1.x ──────────────────────────────────────────────────

/**
 * A part id OpenCode 1.x accepts and sorts after every part made in the same
 * millisecond: `prt_`, the time in 6 bytes of hex with the counter at its
 * highest, then 14 base62 characters.
 */
function partID() {
  const time = (BigInt(Date.now()) * 0x1000n + 0xfffn).toString(16).padStart(12, "0");
  const chars = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  const bytes = crypto.getRandomValues(new Uint8Array(14));
  let tail = "";
  for (const b of bytes) tail += chars[b % 62];
  return `prt_${time.slice(-12)}${tail}`;
}

/** Add crag's words to what a 1.x tool returns, in either result shape. */
function appendToV1Result(output, text) {
  if (!text || !output) return;
  if (typeof output.output === "string") {
    output.output = output.output ? `${output.output}\n\n${text}` : text;
  } else if (Array.isArray(output.content)) {
    output.content.push({ type: "text", text });
  }
}

/** What a 1.x tool returned. */
function v1Result(output) {
  if (!output) return undefined;
  if (typeof output.output === "string") return output.output;
  if (Array.isArray(output.content)) return output.content;
  return undefined;
}

async function server({ directory }) {
  // Sessions a subagent runs in, each with the session it works for: their
  // prompts are the parent agent's words, not a person's, and their replies are
  // not the turn's answer. What such a session read, its parent hears, so crag
  // is told whose it is.
  const parents = new Map();
  const headOf = (id) => {
    let head = parents.get(id);
    for (let n = 0; n < 16 && parents.has(head); n++) head = parents.get(head);
    return head;
  };
  // What crag said before a tool ran, by call, delivered with its result.
  const before = new Map();
  // Failed calls already reported, by call.
  const failed = new Set();
  // Per session: the newest assistant message and its text parts.
  const replies = new Map();

  return {
    dispose: async () => {
      await Promise.allSettled([...running]);
    },

    "chat.message": async (input, output) => {
      if (!wants("prompt") || parents.has(input.sessionID)) return;
      const prompt = output.parts
        .filter((p) => p.type === "text" && !p.synthetic && !p.ignored)
        .map((p) => p.text)
        .join("\n")
        .trim();
      if (!prompt) return;
      const text = await crag("prompt", { session_id: input.sessionID, cwd: directory, prompt });
      if (!text) return;
      output.parts.push({
        id: partID(),
        sessionID: input.sessionID,
        messageID: output.message.id,
        type: "text",
        text,
        synthetic: true,
      });
    },

    "tool.execute.before": async (input, output) => {
      if (!wants("pre-tool")) return;
      const text = await crag("pre-tool", {
        session_id: input.sessionID,
        parent_session_id: headOf(input.sessionID),
        cwd: directory,
        tool_name: input.tool,
        tool_input: output.args,
      });
      stopRefused(text);
      if (text) {
        before.set(input.callID, text);
        bounded(before);
      }
    },

    "tool.execute.after": async (input, output) => {
      const said = before.get(input.callID);
      before.delete(input.callID);
      const text = wants("post-tool")
        ? await crag("post-tool", {
            session_id: input.sessionID,
            parent_session_id: headOf(input.sessionID),
            child_session_id: subagentOf(
              input.tool,
              input.args,
              output && output.metadata,
              output && output.output,
            ),
            cwd: directory,
            tool_name: input.tool,
            tool_input: input.args,
            tool_response: v1Result(output),
          })
        : "";
      appendToV1Result(output, joined(said, text));
    },

    event: async ({ event }) => {
      const p = event && event.properties;
      if (!p) return;
      switch (event.type) {
        case "session.created":
        case "session.updated":
          if (p.info && p.info.parentID) {
            parents.set(p.info.id, p.info.parentID);
            bounded(parents);
          }
          return;
        case "message.updated": {
          const info = p.info;
          if (!info || info.role !== "assistant" || parents.has(info.sessionID)) return;
          const seen = replies.get(info.sessionID);
          if (!seen || seen.messageID !== info.id) {
            replies.set(info.sessionID, { messageID: info.id, parts: new Map() });
            bounded(replies);
          }
          return;
        }
        case "message.part.updated": {
          const part = p.part;
          if (!part) return;
          if (part.type === "text" && !part.synthetic) {
            const seen = replies.get(part.sessionID);
            if (seen && seen.messageID === part.messageID) seen.parts.set(part.id, part.text);
            return;
          }
          // A call that failed never reaches tool.execute.after in 1.x; its
          // error is reported here, once.
          if (
            part.type === "tool" &&
            part.state &&
            part.state.status === "error" &&
            wants("post-tool") &&
            !failed.has(part.callID)
          ) {
            failed.add(part.callID);
            bounded(failed);
            before.delete(part.callID);
            await crag("post-tool", {
              session_id: part.sessionID,
              parent_session_id: headOf(part.sessionID),
              child_session_id: subagentOf(part.tool, part.state.input, part.state.metadata),
              cwd: directory,
              tool_name: part.tool,
              tool_input: part.state.input,
              error: part.state.error || "failed",
            });
          }
          return;
        }
        case "session.idle": {
          const seen = replies.get(p.sessionID);
          replies.delete(p.sessionID);
          if (!seen || !wants("reply")) return;
          const reply = [...seen.parts.values()].join("\n").trim();
          if (!reply) return;
          await crag("reply", { session_id: p.sessionID, cwd: directory, last_assistant_message: reply });
          return;
        }
      }
    },
  };
}

// ── OpenCode 2.x ──────────────────────────────────────────────────

/** What a 2.x tool returned, as text. */
function v2Result(result) {
  if (!result) return undefined;
  if (typeof result.content === "string") return result.content;
  if (Array.isArray(result.content) && result.content.length > 0) {
    return result.content
      .map((c) => (c && c.type === "text" ? c.text : asText(c)))
      .join("\n");
  }
  return asText(result.output);
}

/** A 2.x tool result with crag's words after what the tool returned. */
function withV2Text(result, text) {
  const extra = { type: "text", text };
  let content;
  if (typeof result.content === "string") {
    content = [{ type: "text", text: result.content }, extra];
  } else if (Array.isArray(result.content) && result.content.length > 0) {
    content = [...result.content, extra];
  } else {
    // An empty content is shown as the output's JSON; keep that in front.
    content = [{ type: "text", text: asText(result.output) }, extra];
  }
  return { ...result, content };
}

async function setup(ctx) {
  const controller = new AbortController();
  // Per session: the one it works for, when a subagent runs it, and where it
  // stands.
  const sessions = new Map();
  // What crag said with each session's latest prompt, given to every model
  // request of that turn.
  const atPrompt = new Map();
  // What crag said before a tool ran, by call, delivered with its result.
  const before = new Map();
  // What crag said about calls a Code Mode script made, by session. A script
  // is given a tool's bare output, so words added to its result reach nobody:
  // they go with the script's own result instead.
  const inScript = new Map();

  const fallback = ctx.location && ctx.location.directory;

  /**
   * A session's working folder and, when a subagent runs it, the session at the
   * head of those it works for; cached.
   */
  async function session(sessionID, depth = 0) {
    const known = sessions.get(sessionID);
    if (known) return known;
    let info = { cwd: fallback, head: undefined };
    try {
      const s = await ctx.session.get({ sessionID });
      const parent = s && s.parentID;
      const above = parent && depth < 16 ? await session(parent, depth + 1) : undefined;
      info = {
        cwd: (s && s.location && s.location.directory) || fallback,
        head: (above && above.head) || parent || undefined,
      };
    } catch {}
    sessions.set(sessionID, info);
    bounded(sessions);
    return info;
  }

  /** The text of what the agent answered since the session's last prompt. */
  async function lastReply(sessionID) {
    let messages;
    try {
      messages = await ctx.session.context({ sessionID });
    } catch {
      return "";
    }
    if (!Array.isArray(messages)) return "";
    let start = 0;
    messages.forEach((m, i) => {
      if (m && m.type === "user") start = i + 1;
    });
    return messages
      .slice(start)
      .filter((m) => m && m.type === "assistant" && Array.isArray(m.content))
      .flatMap((m) => m.content)
      .filter((c) => c && c.type === "text" && c.text)
      .map((c) => c.text)
      .join("\n")
      .trim();
  }

  if (wants("prompt")) {
    await ctx.session.hook("prompt", async (event) => {
      atPrompt.delete(event.sessionID);
      const prompt = (event.prompt && event.prompt.text ? event.prompt.text : "").trim();
      if (!prompt) return;
      const s = await session(event.sessionID);
      if (s.head) return;
      const text = await crag("prompt", { session_id: event.sessionID, cwd: s.cwd, prompt });
      if (text) {
        atPrompt.set(event.sessionID, text);
        bounded(atPrompt);
      }
    });
    // A prompt hook's edits become the person's own words in the history,
    // so crag's words ride with the turn's model requests instead.
    await ctx.session.hook("context", (event) => {
      const text = atPrompt.get(event.sessionID);
      if (text) event.system.push({ type: "text", text });
    });
  }

  if (wants("pre-tool")) {
    await ctx.tool.hook("execute.before", async (event) => {
      const s = await session(event.sessionID);
      const text = await crag("pre-tool", {
        session_id: event.sessionID,
        parent_session_id: s.head,
        cwd: s.cwd,
        tool_name: event.tool,
        tool_input: event.input,
      });
      stopRefused(text);
      if (text) {
        before.set(event.id, text);
        bounded(before);
      }
    });
  }

  /** Give the model `text` with the result of `event`'s call. */
  function deliver(event, text) {
    if (event.codemode) {
      if (text) inScript.set(event.sessionID, joined(inScript.get(event.sessionID), text));
      bounded(inScript);
      return;
    }
    const all = joined(inScript.get(event.sessionID), text);
    inScript.delete(event.sessionID);
    if (all) event.result = withV2Text(event.result, all);
  }

  await ctx.tool.hook("execute.after", async (event) => {
    const said = before.get(event.id);
    before.delete(event.id);
    if (!wants("post-tool")) {
      if (event.status === "completed") deliver(event, said);
      return;
    }
    const s = await session(event.sessionID);
    const result = event.result || {};
    const payload = {
      session_id: event.sessionID,
      parent_session_id: s.head,
      child_session_id: subagentOf(event.tool, event.input, result.metadata, v2Result(event.result)),
      cwd: s.cwd,
      tool_name: event.tool,
      tool_input: event.input,
    };
    if (event.status === "error") {
      payload.error = (event.error && event.error.message) || "failed";
      await crag("post-tool", payload);
      return;
    }
    payload.tool_response = v2Result(event.result);
    deliver(event, joined(said, await crag("post-tool", payload)));
  });

  if (wants("reply")) {
    // A turn ends when the session's execution does, however it ended.
    void (async () => {
      for await (const event of ctx.event.subscribe({
        types: [
          "session.execution.succeeded",
          "session.execution.failed",
          "session.execution.interrupted",
        ],
        signal: controller.signal,
      })) {
        const data = event && event.data;
        if (!data || !data.sessionID) continue;
        const s = await session(data.sessionID);
        if (s.head) continue;
        const reply = await lastReply(data.sessionID);
        if (reply) {
          await crag("reply", { session_id: data.sessionID, cwd: s.cwd, last_assistant_message: reply });
        }
      }
    })().catch(() => {});
  }

  return async () => {
    controller.abort();
    await Promise.allSettled([...running]);
  };
}

export default { id: "crag", setup, server };
