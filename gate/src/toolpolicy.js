'use strict';

// Tool-deny policy. Matches denied tool calls in NON-STREAMING responses and
// rewrites them into a well-formed assistant message so agents don't retry
// forever.
//
// SHARP LINE (v1 limit): this only inspects tool calls the MODEL PROPOSED in
// the LLM round-trip. MCP/local tools dispatched outside the round-trip are
// invisible here — pair Gate with native harness hooks for those (v2).

// Compile a rule's toolName into a matcher. A value wrapped in /slashes/ is a
// regex; otherwise exact match.
function nameMatcher(toolName) {
  if (typeof toolName !== 'string') return () => false;
  const m = toolName.match(/^\/(.*)\/([a-z]*)$/);
  if (m) {
    const re = new RegExp(m[1], m[2]);
    return (name) => re.test(name);
  }
  return (name) => name === toolName;
}

// Compile paramPattern into a regex tester over JSON.stringify(input).
function paramMatcher(paramPattern) {
  if (!paramPattern) return () => true; // no param constraint → matches any
  const re = new RegExp(paramPattern);
  return (input) => re.test(JSON.stringify(input == null ? {} : input));
}

// Build a matcher function from config.toolPolicy.deny.
function compileDeny(denyRules) {
  const compiled = (denyRules || []).map((r) => ({
    raw: r,
    matchName: nameMatcher(r.toolName),
    matchParam: paramMatcher(r.paramPattern),
  }));
  // Returns the first matching rule, or null.
  return (name, input) => {
    for (const c of compiled) {
      if (c.matchName(name) && c.matchParam(input)) return c.raw;
    }
    return null;
  };
}

// Rewrite an Anthropic /v1/messages response body in place. Returns
// { rewritten: bool, blocks: [{name, rule}] }.
function rewriteAnthropic(body, matcher) {
  if (!body || !Array.isArray(body.content)) return { rewritten: false, blocks: [] };
  const blocks = [];
  const newContent = [];
  for (const block of body.content) {
    if (block && block.type === 'tool_use') {
      const rule = matcher(block.name, block.input);
      if (rule) {
        blocks.push({ name: block.name, rule });
        newContent.push({
          type: 'text',
          text: `crag Gate blocked tool call ${block.name}: ${describeRule(rule)}`,
        });
        continue;
      }
    }
    newContent.push(block);
  }
  if (blocks.length > 0) {
    body.content = newContent;
    body.stop_reason = 'end_turn';
    delete body.stop_sequence;
  }
  return { rewritten: blocks.length > 0, blocks };
}

// Rewrite an OpenAI /v1/chat/completions response body in place.
function rewriteOpenAI(body, matcher) {
  if (!body || !Array.isArray(body.choices)) return { rewritten: false, blocks: [] };
  const blocks = [];
  for (const choice of body.choices) {
    const msg = choice && choice.message;
    if (!msg || !Array.isArray(msg.tool_calls)) continue;
    const kept = [];
    const blockedNames = [];
    for (const tc of msg.tool_calls) {
      const fn = tc && tc.function;
      const name = fn && fn.name;
      let input = {};
      try { input = fn && fn.arguments ? JSON.parse(fn.arguments) : {}; } catch { input = fn ? fn.arguments : {}; }
      const rule = matcher(name, input);
      if (rule) {
        blocks.push({ name, rule });
        blockedNames.push({ name, rule });
      } else {
        kept.push(tc);
      }
    }
    if (blockedNames.length > 0) {
      const explanation = blockedNames
        .map((b) => `crag Gate blocked tool call ${b.name}: ${describeRule(b.rule)}`)
        .join('\n');
      msg.content = msg.content ? `${msg.content}\n${explanation}` : explanation;
      if (kept.length > 0) {
        msg.tool_calls = kept;
        choice.finish_reason = 'tool_calls';
      } else {
        delete msg.tool_calls;
        choice.finish_reason = 'stop';
      }
    }
  }
  return { rewritten: blocks.length > 0, blocks };
}

function describeRule(rule) {
  const parts = [`tool ${rule.toolName}`];
  if (rule.paramPattern) parts.push(`param ~ /${rule.paramPattern}/`);
  return parts.join(' ');
}

module.exports = { compileDeny, rewriteAnthropic, rewriteOpenAI, nameMatcher, paramMatcher };
