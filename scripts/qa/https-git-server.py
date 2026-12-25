#!/usr/bin/env python3
"""A loopback HTTPS git host that takes access tokens, for the QA harness.

Started by https_host in qa-env.sh. It checks a token, then hands the request
to `git http-backend`, so what a client fetches and pushes is real. Standard
library only; it listens on 127.0.0.1 and nowhere else.

    https-git-server.py <repos> <state> <cert.pem> <key.pem>

<repos> holds the bare repositories, served as /<name>.git. In <state>:

  grants.tsv    read on every request, so a scenario can change it mid-run.
                One grant a line: label, token, repo (or *), and rw, ro or
                revoked. A token may have several.
  requests.log  written here, one line a request: label, method, repo, service
                and status. A request with no credentials is `anonymous`, and a
                token with no grant `unknown`. Never the token itself.
  port          written once the server is listening.

A token is the password of HTTP Basic auth, whatever the username. The answers
follow GitHub: 401 for no token or a bad one, 404 for a repository the token
can't see, 403 for a push with a token that can only read.
"""

import base64
import binascii
import http.server
import os
import re
import socketserver
import ssl
import subprocess
import sys
import threading
from urllib.parse import urlsplit, parse_qs

REPOS, STATE, CERT, KEY = sys.argv[1:5]
LOG_LOCK = threading.Lock()
ROUTE = re.compile(
    r"/(?P<repo>[A-Za-z0-9_-]+)\.git/(?P<op>info/refs|git-upload-pack|git-receive-pack)"
)


def grants_for(token):
    """The label and [(repo, access)] of a token, or None if it has none."""
    label, found = None, []
    with open(os.path.join(STATE, "grants.tsv"), encoding="utf-8") as f:
        for line in f:
            row = line.rstrip("\n").split("\t")
            if len(row) == 4 and row[1] == token:
                label = row[0]
                found.append((row[2], row[3]))
    return (label, found) if found else None


def decide(token, repo, service):
    """Who is asking, and the status that refuses them (None to go on)."""
    if token is None:
        return "anonymous", 401
    known = grants_for(token)
    if known is None:
        return "unknown", 401
    label, grants = known
    access = {a for r, a in grants if r in (repo, "*")}
    if any(a == "revoked" for _, a in grants):
        return label, 401
    if not access or not os.path.isdir(os.path.join(REPOS, repo + ".git")):
        return label, 404
    if service == "git-receive-pack" and "rw" not in access:
        return label, 403
    return label, None


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 60

    def do_GET(self):
        self.serve()

    def do_POST(self):
        self.serve()

    def serve(self):
        # Read whatever the answer is: an unread body would be taken for the
        # connection's next request.
        body = self.read_body()
        url = urlsplit(self.path)
        route = ROUTE.fullmatch(url.path)
        if not route:
            return self.answer("-", "-", "-", 404)
        repo, op = route["repo"], route["op"]
        service = op
        if op == "info/refs":
            service = parse_qs(url.query).get("service", ["-"])[0]
        label, refused = decide(self.token(), repo, service)
        if refused:
            return self.answer(label, repo, service, refused)
        status, headers, out = self.backend(label, url, body)
        self.answer(label, repo, service, status, headers, out)

    def token(self):
        scheme, _, value = self.headers.get("Authorization", "").partition(" ")
        if scheme.lower() != "basic":
            return None
        try:
            return base64.b64decode(value).decode().partition(":")[2]
        except (binascii.Error, UnicodeDecodeError):
            return ""

    def read_body(self):
        # libgit2 sends a push chunked; http-backend wants a length.
        if "chunked" not in self.headers.get("Transfer-Encoding", "").lower():
            return self.rfile.read(int(self.headers.get("Content-Length") or 0))
        body = b""
        while size := int(self.rfile.readline().split(b";")[0], 16):
            body += self.rfile.read(size)
            self.rfile.readline()
        while self.rfile.readline().strip():
            pass
        return body

    def backend(self, label, url, body):
        env = {
            "PATH": os.environ["PATH"],
            "HOME": STATE,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_PROJECT_ROOT": REPOS,
            "GIT_HTTP_EXPORT_ALL": "1",
            "REQUEST_METHOD": self.command,
            "PATH_INFO": url.path,
            "QUERY_STRING": url.query,
            "CONTENT_TYPE": self.headers.get("Content-Type", ""),
            "CONTENT_LENGTH": str(len(body)),
            "HTTP_CONTENT_ENCODING": self.headers.get("Content-Encoding", ""),
            "GIT_PROTOCOL": self.headers.get("Git-Protocol", ""),
            "REMOTE_ADDR": "127.0.0.1",
            # http-backend takes a push only from an authenticated user.
            "REMOTE_USER": label,
        }
        done = subprocess.run(
            ["git", "http-backend"], input=body, env=env, stdout=subprocess.PIPE
        )
        head, _, out = done.stdout.partition(b"\r\n\r\n")
        if done.returncode or not head:
            return 500, [], b""
        status, headers = 200, []
        for line in head.decode().split("\r\n"):
            name, _, value = line.partition(": ")
            if name.lower() == "status":
                status = int(value.split()[0])
            else:
                headers.append((name, value))
        return status, headers, out

    def answer(self, label, repo, service, status, headers=(), body=b""):
        # Logged before it is sent, so it is there once the client is done.
        with LOG_LOCK, open(
            os.path.join(STATE, "requests.log"), "a", encoding="utf-8"
        ) as f:
            f.write(f"{label} {self.command} {repo} {service} {status}\n")
        self.send_response(status)
        if status == 401:
            self.send_header("WWW-Authenticate", 'Basic realm="gage QA"')
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass  # requests.log is the log


class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):
        # HTTPServer's own looks its address up in DNS, only to name itself.
        # That can stall for longer than https_host waits, as it has on a
        # macOS runner, and nothing here may use the network.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def main():
    server = Server(("127.0.0.1", 0), Handler)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(CERT, KEY)
    # The handshake waits for the handler's thread: a client that hangs up on
    # an untrusted certificate must not hold up the accept loop.
    server.socket = tls.wrap_socket(
        server.socket, server_side=True, do_handshake_on_connect=False
    )
    port = os.path.join(STATE, "port")
    with open(port + ".tmp", "w", encoding="utf-8") as f:
        f.write(str(server.server_address[1]))
    os.rename(port + ".tmp", port)
    server.serve_forever()


main()
