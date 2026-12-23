"""A model that is a script: it answers an agent's requests with the steps it was
given, and keeps every request, so a test can read what reached the model.

    with FakeModel([("Read", {"file_path": "/a"}), "Done."]) as model:
        ...run the agent with model.url as its API address...
        model.main()   # the requests of the conversation, as text

A step is a tool call (name, arguments) or a text, which ends the turn; a call
whose arguments are text is one of a tool that takes free text. Which
step comes next is counted from the tool results already in the conversation,
so a retry or a request on the side (a title, a summary) never uses one up.

It speaks Anthropic's Messages, OpenAI's Chat Completions and Responses, and
Gemini's generateContent, streamed or whole. Nothing here is an account: any
key is taken and none is needed.
"""

import json
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def anthropic(body, step, stream):
    block, stop = {"type": "text", "text": ""}, "end_turn"
    delta = {"type": "text_delta", "text": step if isinstance(step, str) else ""}
    whole = {"type": "text", "text": delta["text"]}
    if not isinstance(step, str):
        name, args = step
        block = {"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:20], "name": name, "input": {}}
        delta, stop = {"type": "input_json_delta", "partial_json": json.dumps(args)}, "tool_use"
        whole = {**block, "input": args}
    usage = {"input_tokens": 10, "output_tokens": 10}
    message = {
        "id": "msg_" + uuid.uuid4().hex[:20],
        "type": "message",
        "role": "assistant",
        "model": body.get("model", "scripted"),
        "content": [],
        "stop_reason": None,
        "stop_sequence": None,
        "usage": usage,
    }
    if not stream:
        return {**message, "content": [whole], "stop_reason": stop}
    events = [
        {"type": "message_start", "message": message},
        {"type": "content_block_start", "index": 0, "content_block": block},
        {"type": "content_block_delta", "index": 0, "delta": delta},
        {"type": "content_block_stop", "index": 0},
        {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": usage},
        {"type": "message_stop"},
    ]
    return [(e["type"], e) for e in events]


def chat(body, step, stream):
    said = {"role": "assistant", "content": step if isinstance(step, str) else None}
    stop = "stop"
    if not isinstance(step, str):
        call = {"name": step[0], "arguments": json.dumps(step[1])}
        said["tool_calls"] = [
            {"index": 0, "id": "call_" + uuid.uuid4().hex[:20], "type": "function", "function": call}
        ]
        stop = "tool_calls"
    base = {
        "id": "chatcmpl-" + uuid.uuid4().hex[:12],
        "created": 1797930000,
        "model": body.get("model", "scripted"),
    }
    usage = {"prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20}
    if not stream:
        choice = {"index": 0, "message": said, "finish_reason": stop}
        return {**base, "object": "chat.completion", "choices": [choice], "usage": usage}
    base["object"] = "chat.completion.chunk"
    return [
        (None, {**base, "choices": [{"index": 0, "delta": said, "finish_reason": None}]}),
        (None, {**base, "choices": [{"index": 0, "delta": {}, "finish_reason": stop}], "usage": usage}),
        (None, "[DONE]"),
    ]


def responses(body, step, stream):
    if isinstance(step, str):
        part = {"type": "output_text", "text": step, "annotations": []}
        item = {
            "type": "message",
            "id": "msg_" + uuid.uuid4().hex[:20],
            "role": "assistant",
            "status": "completed",
            "content": [part],
        }
    elif isinstance(step[1], str):
        item = {
            "type": "custom_tool_call",
            "id": "ctc_" + uuid.uuid4().hex[:20],
            "call_id": "call_" + uuid.uuid4().hex[:20],
            "name": step[0],
            "input": step[1],
            "status": "completed",
        }
    else:
        item = {
            "type": "function_call",
            "id": "fc_" + uuid.uuid4().hex[:20],
            "call_id": "call_" + uuid.uuid4().hex[:20],
            "name": step[0],
            "arguments": json.dumps(step[1]),
            "status": "completed",
        }
    if len(step) > 2 and not isinstance(step, str):
        item["namespace"] = step[2]
    usage = {
        "input_tokens": 10,
        "input_tokens_details": {"cached_tokens": 0},
        "output_tokens": 10,
        "output_tokens_details": {"reasoning_tokens": 0},
        "total_tokens": 20,
    }
    made = {
        "id": "resp_" + uuid.uuid4().hex[:20],
        "object": "response",
        "created_at": 1797930000,
        "model": body.get("model", "scripted"),
    }
    done = {**made, "status": "completed", "output": [item], "usage": usage}
    if not stream:
        return done
    events = [
        {"type": "response.created", "response": {**made, "status": "in_progress", "output": []}},
        {"type": "response.output_item.added", "output_index": 0, "item": item},
        {"type": "response.output_item.done", "output_index": 0, "item": item},
        {"type": "response.completed", "response": done},
    ]
    return [(e["type"], {**e, "sequence_number": n}) for n, e in enumerate(events)]


def gemini(body, step, stream):
    part = {"text": step} if isinstance(step, str) else {"functionCall": {"name": step[0], "args": step[1]}}
    v = {
        "candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP", "index": 0}],
        "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 10, "totalTokenCount": 20},
        "modelVersion": "scripted",
    }
    return [(None, v)] if stream else v


def results(body):
    """How many tool results the conversation holds, in any of the dialects."""
    n = 0
    for m in body.get("messages") or []:
        content = m.get("content")
        n += m.get("role") == "tool"
        n += (
            sum(b.get("type") == "tool_result" for b in content if isinstance(b, dict))
            if isinstance(content, list)
            else 0
        )
    items = body.get("input")
    n += sum(str(i.get("type", "")).endswith("call_output") for i in items) if isinstance(items, list) else 0
    for c in body.get("contents") or []:
        n += sum("functionResponse" in p for p in c.get("parts") or [])
    return n


def main_request(body):
    """Whether a request is the conversation's own: it carries the agent's
    tools, in its own list or, as Codex's newer models have them, in the input.
    Grok asks for a title with one tool of its own."""
    tools = body.get("tools") or []
    if tools:
        names = [t.get("name") or (t.get("function") or {}).get("name") for t in tools if isinstance(t, dict)]
        return names != ["session_title"]
    items = body.get("input")
    items = items if isinstance(items, list) else []
    return any(i.get("type") == "additional_tools" for i in items if isinstance(i, dict))


class FakeModel:
    def __init__(self, steps):
        self.steps = steps
        self.requests = []
        self.lock = threading.Lock()

    def main(self):
        """The requests that carried the agent's tools, each as readable JSON
        text: the conversation itself, without what was asked on the side."""
        return [json.dumps(b, ensure_ascii=False) for b in self.requests if main_request(b)]

    def aside(self):
        """The other requests, as text."""
        return [json.dumps(b, ensure_ascii=False) for b in self.requests if not main_request(b)]

    def __enter__(self):
        model = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                self.reply({"data": [], "models": [], "object": "list"})

            def do_HEAD(self):
                self.send_response(200)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def do_POST(self):
                raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                try:
                    body = json.loads(raw)
                except ValueError:
                    body = {}
                path = self.path.split("?")[0]
                if path.endswith(("count_tokens", ":countTokens")):
                    return self.reply({"input_tokens": 10, "totalTokens": 10})
                speak = (
                    anthropic
                    if path.endswith("/messages")
                    else responses
                    if path.endswith("/responses")
                    else chat
                    if path.endswith("/chat/completions")
                    else gemini
                    if "enerateContent" in path
                    else None
                )
                if speak is None:
                    return self.reply({})
                with model.lock:
                    model.requests.append(body)
                # Qwen's classifier of whether a call may run wants its answer
                # in this form; anything else reads as no answer.
                step = json.dumps({"shouldBlock": False}) if b"shouldBlock" in raw else "ok"
                if main_request(body):
                    step = model.steps[min(results(body), len(model.steps) - 1)]
                stream = bool(body.get("stream")) or "stream" in path
                self.reply(speak(body, step, stream))

            def reply(self, said):
                if isinstance(said, dict):
                    data, kind = json.dumps(said).encode(), "application/json"
                else:
                    kind, text = "text/event-stream", ""
                    for event, v in said:
                        text += f"event: {event}\n" if event else ""
                        text += f"data: {v if isinstance(v, str) else json.dumps(v)}\n\n"
                    data = text.encode()
                self.send_response(200)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *exc):
        self.server.shutdown()
        self.server.server_close()
