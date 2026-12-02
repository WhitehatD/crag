"""A counting proxy for a memory server's Anthropic calls: sets the model to Claude Haiku 5.5 (a
self-hosted server may hard-wire another), drops the sampling parameters Haiku 5.5 refuses, adds the
real key, and counts tokens. The server holds only a placeholder key."""
import http.client, json, os, ssl, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

spent = {"model_calls": 0, "input_tokens": 0, "output_tokens": 0, "errors": 0}
lock = threading.Lock()


def take(u):
    if not isinstance(u, dict):
        return
    with lock:
        spent["input_tokens"] += sum(u.get(k) or 0 for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"))
        spent["output_tokens"] += u.get("output_tokens") or 0


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            j = json.loads(body)
            j["model"] = "claude-haiku-5-5"
            for k in ("temperature", "top_p", "top_k"):
                j.pop(k, None)
            body = json.dumps(j).encode()
        except ValueError:
            pass
        headers = {k: v for k, v in self.headers.items() if k.lower() not in
                   ("host", "content-length", "x-api-key", "authorization", "connection", "accept-encoding")}
        headers["x-api-key"], headers["content-length"] = os.environ["ANTHROPIC_API_KEY"], str(len(body))
        up = os.environ.get("SM_UPSTREAM")  # e.g. 127.0.0.1:9500, a relay that adds the key
        conn = (http.client.HTTPConnection(up, timeout=300) if up else
                http.client.HTTPSConnection("api.anthropic.com", timeout=300, context=ssl.create_default_context()))
        with lock:
            spent["model_calls"] += 1
        try:
            conn.request("POST", self.path, body, headers)
            resp = conn.getresponse()
            self.send_response(resp.status)
            for k, v in resp.getheaders():
                if k.lower() not in ("transfer-encoding", "connection", "content-length", "content-encoding"):
                    self.send_header(k, v)
            if "text/event-stream" not in (resp.getheader("content-type") or ""):
                data = resp.read()
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                try:
                    take(json.loads(data).get("usage"))
                except ValueError:
                    pass
            else:
                self.send_header("transfer-encoding", "chunked")
                self.end_headers()
                buf = b""
                while True:
                    chunk = resp.read1(65536)
                    if not chunk:
                        break
                    self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk))
                    buf += chunk
                    *lines, buf = buf.split(b"\n")
                    for line in lines:
                        if line.startswith(b"data:") and b"usage" in line:
                            try:
                                d = json.loads(line[5:])
                                take(d.get("usage") or d.get("message", {}).get("usage"))
                            except ValueError:
                                pass
                self.wfile.write(b"0\r\n\r\n")
        except Exception:
            with lock:
                spent["errors"] += 1
            try:
                self.send_error(502)
            except Exception:
                pass
        finally:
            conn.close()


def start(port=6799):
    srv = ThreadingHTTPServer(("0.0.0.0", port), Proxy)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
