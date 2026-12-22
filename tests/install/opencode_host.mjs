// Loads a plugin the way OpenCode does and plays one session to it, so the
// harness can see what the model would have been given.
//
//     node opencode_host.mjs <plugin.js> <1.x|2.x> <folder>
//
// One JSON request per line on stdin, one JSON answer per line on stdout:
//   {"do":"prompt","session":"ses_…","text":"…"}
//   {"do":"tool","session":"ses_…","tool":"read","args":{…},"result":"…"}
//   {"do":"script","session":"ses_…","tool":"read","args":{…},"result":"…"}   (2.x: from Code Mode)
//   {"do":"failed","session":"ses_…","tool":"bash","args":{…},"error":"…"}
//   {"do":"ended","session":"ses_…","text":"…"}
//   {"do":"close"}
// The answer's `said` is what crag's plugin added for the model.
//
// The hook shapes are OpenCode's: 1.x from @opencode-ai/plugin's Hooks, 2.x
// from packages/plugin/src/promise/{tool,session,plugin}.ts at 6374741.

import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { createInterface } from "node:readline";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [plugin, api, directory] = process.argv.slice(2);

// OpenCode runs on Bun, which reads a `.js` file with `export` as a module.
// Node decides by the nearest package.json, so it is given the same text under
// a name it cannot mistake.
const dir = mkdtempSync(join(tmpdir(), "opencode-host-"));
const copy = join(dir, "plugin.mjs");
writeFileSync(copy, readFileSync(plugin));
const { default: given } = await import(pathToFileURL(copy).href);
rmSync(dir, { recursive: true, force: true });

let n = 0;
const id = (kind) => `${kind}_${String(++n).padStart(6, "0")}`;

async function v1() {
  const hooks = await given.server({ directory, worktree: directory, project: { id: "p" }, client: {}, $: undefined });
  return {
    async prompt({ session, text }) {
      const messageID = id("msg");
      const parts = [{ id: id("prt"), sessionID: session, messageID, type: "text", text }];
      const output = { message: { id: messageID, sessionID: session, role: "user" }, parts };
      await hooks["chat.message"]?.({ sessionID: session, agent: "build", messageID }, output);
      return output.parts.slice(1).map((p) => p.text).join("\n");
    },
    async tool({ session, tool, args, result }) {
      const callID = id("call");
      await hooks["tool.execute.before"]?.({ tool, sessionID: session, callID }, { args });
      const output = { title: tool, output: result, metadata: {} };
      await hooks["tool.execute.after"]?.({ tool, sessionID: session, callID, args }, output);
      return output.output.slice(result.length).trim();
    },
    async failed({ session, tool, args, error }) {
      const callID = id("call");
      await hooks["tool.execute.before"]?.({ tool, sessionID: session, callID }, { args });
      const state = { status: "error", input: args, error, time: { start: 1, end: 2 } };
      const part = { id: id("prt"), sessionID: session, messageID: id("msg"), type: "tool", callID, tool, state };
      await hooks.event?.({ event: { type: "message.part.updated", properties: { part } } });
      return "";
    },
    async ended({ session, text }) {
      const messageID = id("msg");
      const send = (type, properties) => hooks.event?.({ event: { type, properties } });
      await send("message.updated", { info: { id: messageID, sessionID: session, role: "assistant" } });
      await send("message.part.updated", { part: { id: id("prt"), sessionID: session, messageID, type: "text", text } });
      await send("session.idle", { sessionID: session });
      return "";
    },
    close: () => hooks.dispose?.(),
  };
}

async function v2() {
  const hooks = { session: {}, tool: {} };
  const register = (kind) => async (name, run) => {
    (hooks[kind][name] ??= []).push(run);
    return { dispose: async () => {} };
  };
  const fire = async (kind, name, event) => {
    for (const run of hooks[kind][name] ?? []) await run(event);
    return event;
  };
  const answers = new Map();
  const waiting = [];
  let wake = () => {};
  const cleanup = await given.setup({
    app: { name: "opencode", version: "2.6.7" },
    location: { directory },
    options: {},
    session: {
      get: async ({ sessionID }) => ({ id: sessionID, location: { directory } }),
      context: async ({ sessionID }) => answers.get(sessionID) ?? [],
      hook: register("session"),
    },
    tool: { hook: register("tool") },
    event: {
      async *subscribe({ signal }) {
        signal?.addEventListener("abort", () => wake());
        while (!signal?.aborted) {
          while (waiting.length) yield waiting.shift();
          await new Promise((next) => (wake = next));
        }
      },
    },
  });
  const call = (session, tool, args) => ({
    tool,
    codemode: false,
    sessionID: session,
    agent: "build",
    messageID: id("msg"),
    id: id("call"),
    input: args,
  });
  return {
    async prompt({ session, text }) {
      await fire("session", "prompt", { sessionID: session, messageID: id("msg"), prompt: { text } });
      const context = await fire("session", "context", { sessionID: session, system: [], messages: [] });
      return context.system.map((p) => p.text).join("\n");
    },
    async tool({ session, tool, args, result }) {
      const made = call(session, tool, args);
      await fire("tool", "execute.before", made);
      const after = await fire("tool", "execute.after", { ...made, status: "completed", result: { content: result } });
      const content = after.result.content;
      return Array.isArray(content) ? content.slice(1).map((c) => c.text).join("\n") : "";
    },
    // A script is given a tool's bare output; what the model reads is the
    // result of the `execute` call that ran it.
    async script({ session, tool, args, result }) {
      const inner = { ...call(session, tool, args), codemode: true };
      await fire("tool", "execute.before", inner);
      await fire("tool", "execute.after", { ...inner, status: "completed", result: { output: result } });
      return this.tool({ session, tool: "execute", args: { code: "…" }, result });
    },
    async failed({ session, tool, args, error }) {
      const made = call(session, tool, args);
      await fire("tool", "execute.before", made);
      await fire("tool", "execute.after", { ...made, status: "error", error: { message: error } });
      return "";
    },
    async ended({ session, text }) {
      answers.set(session, [
        { type: "user", text: "…" },
        { type: "assistant", content: [{ type: "text", text }] },
      ]);
      waiting.push({ type: "session.execution.succeeded", data: { sessionID: session } });
      wake();
      // The plugin answers this one in its own time: OpenCode does not wait.
      await new Promise((next) => setTimeout(next, 600));
      return "";
    },
    close: () => cleanup?.(),
  };
}

const host = await (api === "1.x" ? v1() : v2());
for await (const line of createInterface({ input: process.stdin })) {
  if (!line.trim()) continue;
  const ask = JSON.parse(line);
  let answer;
  try {
    answer = { said: (await host[ask.do](ask)) ?? "" };
  } catch (e) {
    answer = { error: String((e && e.stack) || e) };
  }
  process.stdout.write(JSON.stringify(answer) + "\n");
  if (ask.do === "close") break;
}
process.exit(0);
