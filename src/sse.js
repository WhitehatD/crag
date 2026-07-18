'use strict';

// SSE synthesizer. When toolPolicy.forceNonStreaming strips a client's
// stream:true, we fetch a non-streaming JSON upstream, (optionally) rewrite
// denied tool calls, then SYNTHESIZE a minimal valid SSE stream back to the
// client so the gate stays transparent — the client sent stream:true and
// still gets a stream it can parse.

// Encode one SSE event. Anthropic uses named events (`event: <name>`);
// OpenAI uses bare `data:` lines.
function sseEvent(name, data) {
  const payload = typeof data === 'string' ? data : JSON.stringify(data);
  if (name) return `event: ${name}\ndata: ${payload}\n\n`;
  return `data: ${payload}\n\n`;
}

// Build an Anthropic Messages SSE stream from a final non-streamed message
// object. Produces: message_start, one content_block per content item
// (start/delta/stop), message_delta (stop_reason + usage), message_stop.
function synthAnthropicSSE(msg) {
  const chunks = [];
  const usage = msg.usage || {};
  // message_start carries the message shell with empty content + input usage.
  const startMsg = {
    ...msg,
    content: [],
    usage: { input_tokens: usage.input_tokens || 0, output_tokens: 0 },
  };
  chunks.push(sseEvent('message_start', { type: 'message_start', message: startMsg }));

  const content = Array.isArray(msg.content) ? msg.content : [];
  content.forEach((block, i) => {
    if (block.type === 'text') {
      chunks.push(sseEvent('content_block_start', {
        type: 'content_block_start', index: i,
        content_block: { type: 'text', text: '' },
      }));
      chunks.push(sseEvent('content_block_delta', {
        type: 'content_block_delta', index: i,
        delta: { type: 'text_delta', text: block.text || '' },
      }));
      chunks.push(sseEvent('content_block_stop', { type: 'content_block_stop', index: i }));
    } else if (block.type === 'tool_use') {
      chunks.push(sseEvent('content_block_start', {
        type: 'content_block_start', index: i,
        content_block: { type: 'tool_use', id: block.id, name: block.name, input: {} },
      }));
      chunks.push(sseEvent('content_block_delta', {
        type: 'content_block_delta', index: i,
        delta: { type: 'input_json_delta', partial_json: JSON.stringify(block.input || {}) },
      }));
      chunks.push(sseEvent('content_block_stop', { type: 'content_block_stop', index: i }));
    } else {
      // Unknown block: emit as a start/stop with the raw block.
      chunks.push(sseEvent('content_block_start', {
        type: 'content_block_start', index: i, content_block: block,
      }));
      chunks.push(sseEvent('content_block_stop', { type: 'content_block_stop', index: i }));
    }
  });

  chunks.push(sseEvent('message_delta', {
    type: 'message_delta',
    delta: { stop_reason: msg.stop_reason || 'end_turn', stop_sequence: msg.stop_sequence || null },
    usage: { output_tokens: usage.output_tokens || 0 },
  }));
  chunks.push(sseEvent('message_stop', { type: 'message_stop' }));
  return chunks.join('');
}

// Build an OpenAI chat.completion SSE stream from a final completion object.
// Produces role delta, content delta(s)/tool_calls delta, finish chunk, [DONE].
function synthOpenAISSE(resp) {
  const chunks = [];
  const base = {
    id: resp.id,
    object: 'chat.completion.chunk',
    created: resp.created,
    model: resp.model,
  };
  const choices = Array.isArray(resp.choices) ? resp.choices : [];
  choices.forEach((choice) => {
    const idx = choice.index || 0;
    const msg = choice.message || {};
    // role delta
    chunks.push(sseEvent(null, { ...base, choices: [{ index: idx, delta: { role: 'assistant' }, finish_reason: null }] }));
    if (msg.content) {
      chunks.push(sseEvent(null, { ...base, choices: [{ index: idx, delta: { content: msg.content }, finish_reason: null }] }));
    }
    if (Array.isArray(msg.tool_calls)) {
      msg.tool_calls.forEach((tc, ti) => {
        chunks.push(sseEvent(null, {
          ...base,
          choices: [{
            index: idx,
            delta: { tool_calls: [{ index: ti, id: tc.id, type: 'function', function: tc.function }] },
            finish_reason: null,
          }],
        }));
      });
    }
    chunks.push(sseEvent(null, { ...base, choices: [{ index: idx, delta: {}, finish_reason: choice.finish_reason || 'stop' }] }));
  });
  chunks.push('data: [DONE]\n\n');
  return chunks.join('');
}

module.exports = { sseEvent, synthAnthropicSSE, synthOpenAISSE };
