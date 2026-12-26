"""Serve the real UI with a stand-in Tauri backend. Usage: serve.py <ui dir> <fixture dir> <port file>"""
import http.server
import pathlib
import sys

ui, fixtures, port_file = map(pathlib.Path, sys.argv[1:4])
here = pathlib.Path(__file__).parent
TYPES = {".html": "text/html", ".js": "text/javascript", ".css": "text/css",
         ".svg": "image/svg+xml", ".json": "application/json"}


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        name = pathlib.PurePosixPath(self.path.split("?")[0]).name or "index.html"
        folder = here if name == "backend.js" else fixtures if name.startswith("doc_") else ui
        try:
            body = (folder / name).read_bytes()
        except OSError:
            self.send_error(404)
            return
        if name == "index.html":
            body = body.replace(b"<head>", b'<head><script src="backend.js"></script>', 1)
        if name == "app.js":  # the app keeps its objects private; checks need to look at them
            body += b"\nwindow.__t = { state, schCanvas, scopeCanvas, boardView, start };"
        self.send_response(200)
        self.send_header("Content-Type", TYPES.get(pathlib.Path(name).suffix, "text/plain"))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
port_file.write_text(str(server.server_port))
server.serve_forever()
