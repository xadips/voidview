#!/usr/bin/env python3
"""HTTPS update feed for the Linux update smoke test.

Serves DIR over TLS on localhost. Requests for a file at the feed root answer with a 302 to
/releases/<file>, which mimics the redirecting front of the production feed. Every request path
is appended to LOG. Usage: linux-update-feed.py DIR CERT KEY PORT LOG
"""
import http.server
import ssl
import sys

directory, cert, key, port, log = sys.argv[1:6]


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=directory, **kwargs)

    def do_GET(self):
        with open(log, "a") as record:
            record.write(self.path + "\n")
        if self.path.count("/") == 1 and self.path != "/":
            self.send_response(302)
            self.send_header("Location", "/releases" + self.path)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if self.path.startswith("/releases/"):
            self.path = self.path[len("/releases") :]
            return super().do_GET()
        self.send_error(404)

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", int(port)), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(cert, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
