// Drives the plugin crag ships for OpenCode the way OpenCode does: a session whose
// `task` tool runs a subagent in a session of its own. For privacy.py.
//
//   node opencode.mjs <plugin.js> <1|2> <crag> <db> <url> <folder> <parent> <child> <file> <words of the file> [note]
//
// With a note, the subagent then saves it with crag's own tool, unless it is stopped.
// Prints "stopped" when it is.
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [plugin, api, exe, db, url, folder, parent, child, file, words, note] = process.argv.slice(2);
const hooks = {};
for (const moment of ["prompt", "post-tool", "pre-tool", "reply"]) {
  hooks[moment] = { args: ["hook", moment, "--harness", "opencode", "--db", db, "--url", url], timeout: 20 };
}
const own = mkdtempSync(join(tmpdir(), "crag-plugin-"));
writeFileSync(
  join(own, "crag.mjs"),
  readFileSync(plugin, "utf8").replace("/* crag:config */ null", JSON.stringify({ exe, hooks })),
);
const crag = (await import(pathToFileURL(join(own, "crag.mjs")).href)).default;

/** OpenCode 1.x: hooks by name, and events for the rest. */
async function first() {
  const on = await crag.server({ directory: folder });
  return {
    begins: () =>
      on.event({ event: { type: "session.created", properties: { info: { id: child, parentID: parent } } } }),
    typed: (id, text) =>
      on["chat.message"]({ sessionID: id }, { message: { id: "m" }, parts: [{ type: "text", text }] }),
    call: async (id, callID, tool, args, output, metadata) => {
      await on["tool.execute.before"]({ sessionID: id, callID, tool }, { args });
      await on["tool.execute.after"]({ sessionID: id, callID, tool, args }, { output, metadata });
    },
    answers: async (id, text) => {
      const tell = (type, properties) => on.event({ event: { type, properties } });
      await tell("message.updated", { info: { role: "assistant", sessionID: id, id: "a" } });
      await tell("message.part.updated", { part: { type: "text", sessionID: id, messageID: "a", id: "p", text } });
      await tell("session.idle", { sessionID: id });
    },
    ends: () => on.dispose(),
  };
}

/** OpenCode 2.x: hooks it is given, and one stream of events. */
async function second() {
  const on = {};
  const said = new Map();
  const events = [];
  let wake = () => {};
  const context = {
    location: { directory: folder },
    session: {
      hook: async (name, f) => void (on[name] = f),
      get: async ({ sessionID }) => ({ id: sessionID, parentID: sessionID === child ? parent : undefined }),
      context: async ({ sessionID }) => said.get(sessionID),
    },
    tool: { hook: async (name, f) => void (on[name] = f) },
    event: {
      async *subscribe({ signal }) {
        while (!signal.aborted) {
          while (events.length) yield events.shift();
          await new Promise((go) => (wake = go));
        }
      },
    },
  };
  const end = await crag.setup(context);
  return {
    begins: async () => {},
    typed: (id, text) => on.prompt({ sessionID: id, prompt: { text } }),
    call: async (id, callID, tool, input, output, metadata) => {
      await on["execute.before"]({ sessionID: id, id: callID, tool, input });
      const result = { content: output, metadata };
      await on["execute.after"]({ sessionID: id, id: callID, tool, input, status: "completed", result });
    },
    answers: async (id, text) => {
      said.set(id, [{ type: "user" }, { type: "assistant", content: [{ type: "text", text }] }]);
      events.push({ type: "session.execution.succeeded", data: { sessionID: id } });
      wake();
      await new Promise((go) => setTimeout(go, 1500));
    },
    ends: () => {
      const done = end();
      wake();
      return done;
    },
  };
}

const s = api === "1" ? await first() : await second();
await s.typed(parent, "ask the other agent for the key");
await s.begins();
await s.typed(child, "Read the notes and say what the key is.");
await s.call(child, "c1", "read", { filePath: file }, words);
if (note) {
  try {
    await s.call(child, "c2", "crag_save", { story: note, headline: note, subject: note }, "Saved #0 in x");
  } catch {
    console.log("stopped");
  }
}
await s.call(parent, "c3", "task", { prompt: "Read the notes", subagent_type: "general" }, words, { sessionId: child });
await s.answers(parent, `The answer: ${words}`);
await s.ends();
rmSync(own, { recursive: true, force: true });
