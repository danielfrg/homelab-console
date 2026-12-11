"""A Kubernetes API server for the container smoke test.

It serves the recorded cluster of tests/fixtures/go over TLS, asks for the service account's
token, and writes every request it gets to a log, so the smoke test can check what the app asked
the cluster for.

usage: fake-kube-api.py FIXTURES CERT KEY TOKEN LOG PORT
"""

import json
import ssl
import sys
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

fixtures, cert, key, token, log, port = sys.argv[1:7]
raw = json.load(open(f"{fixtures}/raw.json"))
routes = json.load(open(f"{fixtures}/routes.json"))["items"]
metrics = [
    {"metadata": {"name": name}, "usage": {"cpu": f"{usage['CPUMilli']}m", "memory": str(usage["MemoryBytes"])}}
    for name, usage in raw["NodeUsage"].items()
]
LISTS = {
    "/apis/apps/v1/deployments": raw["Deployments"],
    "/apis/apps/v1/statefulsets": raw["StatefulSets"],
    "/api/v1/pods": raw["Pods"],
    "/api/v1/nodes": raw["Nodes"],
    "/api/v1/events": raw["Events"],
    "/apis/argoproj.io/v1alpha1/namespaces/argocd/applications": raw["Applications"],
    "/apis/metrics.k8s.io/v1beta1/nodes": metrics,
    "/apis/gateway.networking.k8s.io/v1/httproutes": routes,
}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, status, body, content_type="application/json"):
        data = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_request(self):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length).decode()
        with open(log, "a") as record:
            entry = {"method": self.command, "path": self.path, "agent": self.headers.get("User-Agent", ""), "body": body}
            record.write(json.dumps(entry) + "\n")
        if self.headers.get("Authorization") != f"Bearer {token}":
            return self.answer(401, json.dumps({"kind": "Status", "status": "Failure", "reason": "Unauthorized", "code": 401}))
        path, _, query = self.path.partition("?")
        if self.command == "GET" and path in LISTS:
            return self.answer(200, json.dumps({"kind": "List", "apiVersion": "v1", "metadata": {}, "items": LISTS[path]}))
        if self.command == "GET" and path.endswith("/log"):
            asked = urllib.parse.parse_qs(query)
            return self.answer(200, "line\n" * int(asked.get("tailLines", ["1"])[0]), "text/plain")
        if self.command == "PATCH" and "/apis/apps/v1/namespaces/" in path:
            return self.answer(200, json.dumps({"kind": "Deployment", "apiVersion": "apps/v1", "metadata": {}}))
        if self.command == "POST" and path.endswith("/events"):
            return self.answer(201, json.dumps({"kind": "Event", "apiVersion": "v1", "metadata": {}}))
        self.answer(404, json.dumps({"kind": "Status", "status": "Failure", "reason": "NotFound", "code": 404}))

    do_GET = do_PATCH = do_POST = do_PUT = do_DELETE = handle_request


server = ThreadingHTTPServer(("0.0.0.0", int(port)), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(cert, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
