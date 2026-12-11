#!/usr/bin/env bash
# Runs the image the way it is deployed (read-only root, no volume, no secret) and checks it end
# to end: first with a cluster that does not answer, then inside a simulated cluster, with a
# service account's token and certificate authority and an API server that records what the app
# asks it.
set -euo pipefail
image_ref=${1:?usage: container-smoke.sh IMAGE}
here=$(cd "$(dirname "$0")/.." && pwd)
smoke_dir=$(mktemp -d)
smoke_suffix=$(basename "$smoke_dir" | tr -cd '[:alnum:]' | tr '[:upper:]' '[:lower:]')
server_name="homelab-console-smoke-$smoke_suffix"
api_name="homelab-console-smoke-$smoke_suffix-api"
network_name="homelab-console-smoke-$smoke_suffix-net"
# A documentation network (RFC 5737), so the API server has an address a certificate can name.
api_address=192.0.2.10
cleanup() {
  docker rm -f "$server_name" "$api_name" >/dev/null 2>&1 || true
  docker network rm "$network_name" >/dev/null 2>&1 || true
  rm -rf "$smoke_dir"
}
trap cleanup EXIT

[[ $(docker image inspect "$image_ref" --format '{{.Config.User}}') == 65532:65532 ]]

start_server() {
  local listen_port
  listen_port=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1]);s.close()')
  base="http://127.0.0.1:$listen_port"
  docker run -d --name "$server_name" --read-only -p "127.0.0.1:$listen_port:8080" \
    -e "HOMELAB_CONSOLE_MCP_ALLOWED_HOSTS=apps.example.net" "$@" "$image_ref" >/dev/null
  for _ in {1..100}; do
    if curl --fail --silent "$base/readyz" >/dev/null; then return; fi
    sleep .2
  done
  docker logs "$server_name"
  return 1
}
status() {
  curl --silent -o /dev/null -w '%{http_code}' "$@"
}
mcp() {
  curl --fail --silent -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
    -d "$1" "$base/mcp"
}
tool() {
  mcp "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"
}

# A cluster that does not answer: the app starts, serves its page and says the cluster is unavailable.
cat > "$smoke_dir/config" <<'YAML'
apiVersion: v1
kind: Config
clusters:
  - name: smoke
    cluster:
      server: https://127.0.0.1:1
contexts:
  - name: smoke
    context:
      cluster: smoke
current-context: smoke
YAML
chmod 755 "$smoke_dir"
chmod 644 "$smoke_dir/config"
start_server -v "$smoke_dir/config:/kube/config:ro" -e KUBECONFIG=/kube/config
[[ $(curl --fail --silent "$base/healthz") == ok ]]
curl --fail --silent "$base/" > "$smoke_dir/index.html"
python3 - "$smoke_dir/index.html" > "$smoke_dir/asset" <<'PY'
import re,sys
text=open(sys.argv[1]).read()
asset=re.search(r'src="(/build/assets/[^"]+\.js)"',text)
assert asset, 'built frontend asset missing'
assert '<title data-inertia="title">Homelab Console</title>' in text, 'the page is not titled'
print(asset.group(1))
PY
curl --fail --silent "$base$(cat "$smoke_dir/asset")" >/dev/null
[[ $(curl --fail --silent "$base/api/config") == '{"restart_enabled":true}' ]]
[[ $(status "$base/api/overview") == 503 ]]
[[ $(status "$base/api/docs") == 404 ]]
# The probes and the page answer on any host, as a probe by pod address needs.
[[ $(status -H 'Host: 192.0.2.99:8080' "$base/readyz") == 200 ]]
[[ $(status -H 'Host: 192.0.2.99:8080' "$base/") == 200 ]]
# Logs, restart and MCP only answer localhost and the allowed hosts.
[[ $(status -H 'Host: evil.example.net' "$base/api/logs?workload=x") == 403 ]]
[[ $(status -H 'Host: evil.example.net' -H 'Content-Type: application/json' -d '{"workload":"x"}' "$base/api/restart") == 403 ]]
ping='{"jsonrpc":"2.0","id":1,"method":"ping"}'
accept='Accept: application/json, text/event-stream'
[[ $(status -H 'Host: evil.example.net' -H 'Content-Type: application/json' -H "$accept" -d "$ping" "$base/mcp") == 403 ]]
[[ $(status -H 'Host: apps.example.net' -H 'Content-Type: application/json' -H "$accept" -d "$ping" "$base/mcp") == 200 ]]
[[ $(status -H 'Origin: https://evil.example.net' -H 'Content-Type: application/json' -H "$accept" -d "$ping" "$base/mcp") == 403 ]]
[[ $(status "$base/mcp") == 405 ]]
mcp '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | python3 -c '
import json,sys
names=[tool["name"] for tool in json.load(sys.stdin)["result"]["tools"]]
assert names==["get_app","get_logs","get_overview","list_apps","list_pods","restart"], names'
tool get_overview '{}' | python3 -c '
import json,sys
result=json.load(sys.stdin)["result"]
assert result["isError"] is True and result["content"][0]["text"]=="Cluster data unavailable; try again", result'

# Stopping is graceful.
docker stop --time 30 "$server_name" >/dev/null
[[ $(docker inspect "$server_name" --format '{{.State.ExitCode}}') == 0 ]]
docker rm "$server_name" >/dev/null

# Inside a cluster: the service account's token and certificate authority, and the API server
# at the address the two KUBERNETES_SERVICE variables name.
account="$smoke_dir/serviceaccount"
mkdir "$account"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=smoke-ca' \
  -keyout "$smoke_dir/ca.key" -out "$account/ca.crt" >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -subj '/CN=kube-apiserver' \
  -keyout "$smoke_dir/api.key" -out "$smoke_dir/api.csr" >/dev/null 2>&1
printf 'subjectAltName=IP:%s\n' "$api_address" > "$smoke_dir/san.cnf"
openssl x509 -req -in "$smoke_dir/api.csr" -CA "$account/ca.crt" -CAkey "$smoke_dir/ca.key" -CAcreateserial \
  -days 1 -extfile "$smoke_dir/san.cnf" -out "$smoke_dir/api.crt" >/dev/null 2>&1
printf 'smoke-token' > "$account/token"
printf 'default' > "$account/namespace"
: > "$smoke_dir/requests.log"
chmod -R a+rX "$smoke_dir"
chmod a+rw "$smoke_dir/requests.log"

docker network create --subnet 192.0.2.0/24 "$network_name" >/dev/null
docker run -d --name "$api_name" --network "$network_name" --ip "$api_address" \
  -v "$here/scripts/fake-kube-api.py:/fake-kube-api.py:ro" -v "$here/tests/fixtures/go:/fixtures:ro" -v "$smoke_dir:/smoke" \
  python:3.14-alpine python /fake-kube-api.py /fixtures /smoke/api.crt /smoke/api.key smoke-token /smoke/requests.log 6443 >/dev/null
start_server --network "$network_name" -v "$account:/var/run/secrets/kubernetes.io/serviceaccount:ro" \
  -e "KUBERNETES_SERVICE_HOST=$api_address" -e KUBERNETES_SERVICE_PORT=6443
# The API server may still be starting: the console says unavailable until it answers.
for _ in {1..150}; do
  if [[ $(status "$base/api/overview") == 200 ]]; then break; fi
  sleep .2
done

curl --fail --silent "$base/api/overview" | python3 -c '
import json,sys
overview=json.load(sys.stdin)
assert overview["stale"] is False and overview["argo_available"] and overview["metrics_available"], overview
assert len(overview["nodes"])==6 and overview["app_totals"]["synced"]==4, overview'
curl --fail --silent "$base/api/apps/frigate" | python3 -c '
import json,sys
app=json.load(sys.stdin)
assert app["app"]["name"]=="home-assistant" and app["matched_workload"]=="frigate", app
assert [w["name"] for w in app["workloads"]]==["frigate","home-assistant"], app'
curl --fail --silent "$base/api/links" | python3 -c '
import json,sys
assert len(json.load(sys.stdin)["apps"])==8'
[[ $(curl --fail --silent "$base/api/logs?workload=frigate&lines=3" | python3 -c 'import json,sys;print(json.load(sys.stdin)["text"])') == $'line\nline\nline' ]]
# MCP reads the same snapshot as the API.
tool list_apps '{"status":"problems"}' | python3 -c '
import json,sys
result=json.load(sys.stdin)["result"]["structuredContent"]
assert [app["name"] for app in result["apps"]]==["Bare","monitoring","multi","plex","sonarr"], result'
# A restart from the page: the annotation, and an event that says who asked and why.
curl --fail --silent -H 'Content-Type: application/json' -H 'Sec-Fetch-Site: same-origin' \
  -d '{"workload":"frigate","reason":"smoke"}' "$base/api/restart" | python3 -c '
import json,sys
result=json.load(sys.stdin)
assert [w["name"] for w in result["restarted"]]==["frigate"], result'
[[ $(status -H 'Content-Type: application/json' -H 'Sec-Fetch-Site: cross-site' -d '{"workload":"sonarr"}' "$base/api/restart") == 403 ]]

# What the app asked the cluster for: only these lists, the log, and the two writes of a restart.
python3 - "$smoke_dir/requests.log" <<'PY'
import json,sys
requests=[json.loads(line) for line in open(sys.argv[1])]
assert requests and all(request["agent"]=="homelab-console" for request in requests), requests[:3]
seen={(request["method"], request["path"].split("?")[0]) for request in requests}
expected={
    ("GET","/apis/apps/v1/deployments"), ("GET","/apis/apps/v1/statefulsets"), ("GET","/api/v1/pods"), ("GET","/api/v1/nodes"),
    ("GET","/api/v1/events"), ("GET","/apis/argoproj.io/v1alpha1/namespaces/argocd/applications"),
    ("GET","/apis/metrics.k8s.io/v1beta1/nodes"), ("GET","/apis/gateway.networking.k8s.io/v1/httproutes"),
    ("GET","/api/v1/namespaces/default/pods/frigate-abc/log"),
    ("PATCH","/apis/apps/v1/namespaces/default/deployments/frigate"), ("POST","/api/v1/namespaces/default/events"),
}
assert seen==expected, sorted(seen ^ expected)
assert not any("secret" in request["path"] or "configmap" in request["path"] for request in requests)
patch=[request for request in requests if request["method"]=="PATCH"]
assert len(patch)==1 and "kubectl.kubernetes.io/restartedAt" in patch[0]["body"], patch
event=json.loads([request for request in requests if request["method"]=="POST"][0]["body"])
assert event["message"]=="Restarted by homelab-console via ui: smoke" and event["involvedObject"]["name"]=="frigate", event
PY

printf 'Container verified: nonroot, read-only filesystem, page and assets, probes, host rules, MCP, and a simulated cluster over TLS with a service account.\n'
