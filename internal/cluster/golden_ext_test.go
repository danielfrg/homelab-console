package cluster_test

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/danielfrg/homelab-console/internal/apps"
	"github.com/danielfrg/homelab-console/internal/cluster"
	"github.com/danielfrg/homelab-console/internal/httpapi"
	"github.com/danielfrg/homelab-console/internal/mcp"
)

type exchange struct {
	Name     string            `json:"name"`
	Method   string            `json:"method"`
	Path     string            `json:"path"`
	Host     string            `json:"host"`
	Headers  map[string]string `json:"headers"`
	Body     string            `json:"body"`
	Status   int               `json:"status"`
	Response map[string]string `json:"response_headers"`
	Text     string            `json:"response_body"`
}

type linkSource struct{ apps []apps.App }

func (s linkSource) List(context.Context) ([]apps.App, error) { return s.apps, nil }

type recorder struct {
	handler   http.Handler
	exchanges []exchange
}

func (r *recorder) do(name, method, path, host string, headers map[string]string, body string) {
	req := httptest.NewRequest(method, "http://localhost"+path, strings.NewReader(body))
	req.Host = host
	for k, v := range headers {
		req.Header.Set(k, v)
	}
	w := httptest.NewRecorder()
	r.handler.ServeHTTP(w, req)
	kept := map[string]string{}
	for _, h := range []string{"Content-Type", "Cache-Control", "Allow"} {
		if v := w.Header().Get(h); v != "" {
			kept[strings.ToLower(h)] = v
		}
	}
	if headers == nil {
		headers = map[string]string{}
	}
	r.exchanges = append(r.exchanges, exchange{name, method, path, host, headers, body, w.Code, kept, w.Body.String()})
}

func (r *recorder) get(path string) { r.do("", "GET", path, "localhost:8080", nil, "") }

func (r *recorder) rpc(method string, params any) {
	body, _ := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
	r.do(method, "POST", "/mcp", "localhost:8080", map[string]string{"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}, string(body))
}

func (r *recorder) tool(name string, args any) {
	r.rpc("tools/call", map[string]any{"name": name, "arguments": args})
}

func TestGolden(t *testing.T) {
	dir := os.Getenv("GOLDEN_DIR")
	if dir == "" {
		t.Skip("GOLDEN_DIR not set")
	}
	write := func(name string, value any) {
		data, err := json.MarshalIndent(value, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, name), append(data, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	raw := cluster.GoldenRaw()
	write("raw.json", raw)
	snapshot := cluster.Build(raw, cluster.GoldenNow)
	write("snapshot.json", snapshot)
	write("overview.json", snapshot.Overview(cluster.GoldenNow))
	write("summaries.json", snapshot.Summaries())
	details := map[string]any{}
	for _, name := range []string{"home-assistant", "frigate", "monitoring", "grafana", "sonarr", "Bare", "multi", "vault", "plex"} {
		app, matched, err := snapshot.FindApp(name)
		if err != nil {
			t.Fatal(name, err)
		}
		details[name] = mcp.AppDetail(snapshot, app, matched)
	}
	write("details.json", details)
	custom := cluster.BuildWithRoleLabel(raw, cluster.GoldenNow, "example.org/role")
	write("nodes-custom-role.json", custom.Nodes)
	noMetrics := raw
	noMetrics.NodeUsage, noMetrics.MetricsErr, noMetrics.ArgoErr = nil, errors.New("no metrics"), errors.New("no argo")
	noMetrics.Applications = nil
	write("snapshot-partial.json", cluster.Build(noMetrics, cluster.GoldenNow))
	write("quantities.json", cluster.GoldenQuantities([]string{
		"0", "1", "4", "500m", "250m", "1500m", "156340231n", "999999n", "1n", "1500u", "1u", "0.5", "1.5", "2.0005", ".5", "5.",
		"1k", "1M", "1G", "1T", "1500M", "1Ki", "1Mi", "1Gi", "16Gi", "7928388Ki", "3123456Ki", "1Ti", "128974848", "129e6", "1e3", "1E3", "1.5e3", "123Mi", "0.1Gi",
		"1.5Gi", "100m", "1e-3", "12e-1", "+1", "-1", "", " 1", "1 ", "abc", "1x", "1mi", "1KI", "1Kii", "1m1", "1.2.3", "0x10", "1_000", "9223372036854775807", "9223372036854775808", "1Ei", "8Ei", "100Pi",
	}))

	var links []apps.App
	data, err := os.ReadFile(filepath.Join(dir, "links.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, &links); err != nil {
		t.Fatal(err)
	}
	catalog := apps.NewCatalog(linkSource{links})
	jsonHeaders := map[string]string{"Content-Type": "application/json"}

	r := &recorder{handler: httpapi.NewHandler(nil, catalog, cluster.GoldenConsole(raw, true, nil), "apps.example.net")}
	for _, path := range []string{
		"/healthz", "/readyz", "/api/config", "/api/overview", "/api/links", "/api/links?refresh=true", "/api/links?refresh=nope",
		"/api/apps", "/api/apps?status=problems", "/api/apps?status=all&query=%20FRI%20", "/api/apps?query=home", "/api/apps?status=bogus",
		"/api/apps/frigate", "/api/apps/%20HOME-ASSISTANT%20", "/api/apps/monitoring", "/api/apps/nope", "/api/apps/x", "/api/apps/default%2Fx", "/api/apps/coredns",
		"/api/pods", "/api/pods?problems_only=true", "/api/pods?app=HOME-assistant&node=node-02", "/api/pods?namespace=vault", "/api/pods?node=nowhere", "/api/pods?problems_only=maybe",
		"/api/logs?workload=frigate", "/api/logs?pod=default%2Fsonarr-abc&previous=true&lines=3", "/api/logs?workload=frigate&previous=true",
		"/api/logs?pod=restarted&container=sidecar&previous=true&lines=1", "/api/logs?pod=restarted&container=nope", "/api/logs?workload=grafana&lines=2",
		"/api/logs", "/api/logs?pod=nope", "/api/logs?pod=x&lines=900", "/api/logs?workload=x", "/api/logs?workload=scaled-down", "/api/logs?workload=nope", "/api/logs?lines=abc&pod=x", "/api/logs?pod=frigate-abc&lines=-1",
		"/api/missing", "/api", "/api/", "/api/docs", "/api/openapi.json", "/api/restart", "/nope", "/.env",
	} {
		r.get(path)
	}
	r.do("", "POST", "/api/links", "localhost:8080", nil, "")
	r.do("", "HEAD", "/api/links", "localhost:8080", nil, "")
	r.do("", "DELETE", "/api/apps/frigate", "localhost:8080", nil, "")
	// Hosts and origins of the endpoints that reveal logs or change the cluster.
	r.do("", "GET", "/api/logs?workload=frigate", "rebind.evil.example", nil, "")
	r.do("", "GET", "/api/logs?workload=frigate", "apps.example.net", nil, "")
	r.do("", "GET", "/api/logs?workload=frigate", "APPS.example.net:443", nil, "")
	r.do("", "GET", "/api/logs?workload=frigate", "[::1]:8080", nil, "")
	r.do("", "GET", "/api/overview", "rebind.evil.example", nil, "")
	r.do("", "POST", "/api/restart", "rebind.evil.example", jsonHeaders, `{"workload":"frigate"}`)
	restart := func(name string, headers map[string]string, body string) {
		r.do(name, "POST", "/api/restart", "apps.example.net", headers, body)
	}
	restart("cross-site", map[string]string{"Content-Type": "application/json", "Sec-Fetch-Site": "cross-site"}, `{"workload":"frigate"}`)
	restart("same-site", map[string]string{"Content-Type": "application/json", "Sec-Fetch-Site": "same-site"}, `{"workload":"frigate"}`)
	restart("other origin", map[string]string{"Content-Type": "application/json", "Origin": "https://evil.example"}, `{"workload":"frigate"}`)
	restart("bad origin", map[string]string{"Content-Type": "application/json", "Origin": "null"}, `{"workload":"frigate"}`)
	restart("text", map[string]string{"Content-Type": "text/plain", "Origin": "http://apps.example.net"}, `{"workload":"frigate"}`)
	restart("no content type", nil, `{"workload":"frigate"}`)
	restart("not json", jsonHeaders, `nope`)
	restart("empty", jsonHeaders, ``)
	restart("unknown field", jsonHeaders, `{"workload":"frigate","extra":1}`)
	restart("wrong type", jsonHeaders, `{"workload":7}`)
	restart("nothing", jsonHeaders, `{}`)
	restart("both", jsonHeaders, `{"workload":"frigate","app":"home-assistant"}`)
	restart("opted out", jsonHeaders, `{"workload":"vault"}`)
	restart("no app", jsonHeaders, `{"workload":"coredns"}`)
	restart("unknown", jsonHeaders, `{"workload":"nope"}`)
	restart("ambiguous", jsonHeaders, `{"workload":"x"}`)
	restart("in progress", jsonHeaders, `{"workload":"default/x"}`)
	restart("app is a workload", jsonHeaders, `{"app":"frigate"}`)
	restart("unknown app", jsonHeaders, `{"app":"nope"}`)
	restart("app without restartable workloads", jsonHeaders, `{"app":"vault"}`)
	restart("app without workloads", jsonHeaders, `{"app":"bare"}`)
	restart("ok", map[string]string{"Content-Type": "application/json; charset=utf-8", "Origin": "http://apps.example.net", "Sec-Fetch-Site": "same-origin"}, `{"workload":"frigate","reason":"frozen"}`)
	restart("ok app", jsonHeaders, `{"app":" Home-Assistant "}`)
	restart("ok third", jsonHeaders, `{"workload":"default/FRIGATE"}`)
	restart("too many", jsonHeaders, `{"workload":"frigate"}`)
	restart("app with a stuck workload", jsonHeaders, `{"app":"monitoring"}`)

	// MCP.
	r.rpc("initialize", map[string]any{"protocolVersion": "2025-06-18", "capabilities": map[string]any{}, "clientInfo": map[string]any{"name": "golden", "version": "1"}})
	r.rpc("initialize", map[string]any{"protocolVersion": "1999-01-01", "capabilities": map[string]any{}, "clientInfo": map[string]any{"name": "golden", "version": "1"}})
	r.do("notification", "POST", "/mcp", "localhost:8080", map[string]string{"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}, `{"jsonrpc":"2.0","method":"notifications/initialized"}`)
	r.rpc("ping", nil)
	r.rpc("tools/list", map[string]any{})
	r.rpc("resources/list", map[string]any{})
	r.rpc("nope/nope", map[string]any{})
	r.tool("get_overview", map[string]any{})
	r.tool("get_overview", nil)
	r.tool("get_overview", map[string]any{"extra": true})
	for _, args := range []map[string]any{
		{}, {"query": "FRIGATE"}, {"query": "home.example"}, {"query": "grafana.example.net"}, {"status": "problems"}, {"status": " ALL "}, {"status": "weird"},
		{"limit": 1}, {"limit": 2, "offset": 1}, {"offset": 100}, {"limit": 0}, {"limit": 101}, {"offset": -1}, {"limit": "x"}, {"limit": 1.5}, {"bogus": 1}, {"limit": nil},
	} {
		r.tool("list_apps", args)
	}
	for _, args := range []map[string]any{{"name": "frigate"}, {"name": "sonarr"}, {"name": "monitoring"}, {"name": "nope"}, {"name": "x"}, {"name": "other/x"}, {}, {"name": 5}} {
		r.tool("get_app", args)
	}
	for _, args := range []map[string]any{
		{}, {"problems_only": true}, {"app": "home-assistant", "node": "node-02"}, {"namespace": "vault"}, {"limit": 2}, {"limit": 2, "offset": 2, "problems_only": true}, {"limit": 500}, {"problems_only": "yes"},
	} {
		r.tool("list_pods", args)
	}
	for _, args := range []map[string]any{
		{"workload": "home-assistant"}, {"pod": "default/sonarr-abc", "previous": true, "lines": 2}, {"workload": "home-assistant", "previous": true}, {}, {"pod": "nope"}, {"pod": "frigate-abc", "lines": 501}, {"workload": "x"}, {"lines": "many"},
	} {
		r.tool("get_logs", args)
	}
	for _, args := range []map[string]any{
		{"workload": "sonarr", "reason": "  stuck  "}, {"workload": "frigate"}, {"workload": "vault"}, {}, {"workload": "nope"}, {"app": "frigate"}, {"app": "plex"}, {"workload": 1},
	} {
		r.tool("restart", args)
	}
	r.tool("nope", map[string]any{})
	mcpHeaders := map[string]string{"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
	ping := `{"jsonrpc":"2.0","id":1,"method":"ping"}`
	r.do("malformed", "POST", "/mcp", "localhost:8080", mcpHeaders, `{nope`)
	r.do("no accept", "POST", "/mcp", "localhost:8080", jsonHeaders, ping)
	r.do("text body", "POST", "/mcp", "localhost:8080", map[string]string{"Content-Type": "text/plain", "Accept": "application/json, text/event-stream"}, ping)
	r.do("batch", "POST", "/mcp", "localhost:8080", mcpHeaders, `[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"ping"}]`)
	for _, method := range []string{"GET", "HEAD", "PUT", "DELETE"} {
		r.do("method", method, "/mcp", "localhost:8080", nil, "")
	}
	for _, tc := range []struct{ host, origin string }{
		{"localhost:8080", ""}, {"[::1]:8080", ""}, {"127.0.0.1", ""}, {"apps.example.net", ""}, {"evil.net", ""},
		{"apps.example.net", "https://evil.net"}, {"apps.example.net", "null"}, {"apps.example.net", "https://apps.example.net/"}, {"apps.example.net", "https://apps.example.net"},
		{"apps.example.net", "http://APPS.example.net"}, {"apps.example.net", "https://user@apps.example.net"}, {"apps.example.net:", ""}, {"apps.example.net:99999", ""},
		{"apps.example.net.evil", ""}, {"user@apps.example.net", ""}, {"apps.example.net", "https://apps.example.net?"}, {"apps.example.net", "https://apps.example.net#"},
		{"apps.example.net:8080", "https://apps.example.net"}, {"apps.example.net:8080", "https://apps.example.net:8080"}, {"APPS.Example.NET", ""}, {"::1", ""}, {"apps.example.net", "ftp://apps.example.net"},
	} {
		headers := map[string]string{"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
		if tc.origin != "" {
			headers["Origin"] = tc.origin
		}
		r.do("policy", "POST", "/mcp", tc.host, headers, ping)
	}
	write("exchanges.json", r.exchanges)

	off := &recorder{handler: httpapi.NewHandler(nil, catalog, cluster.GoldenConsole(raw, false, nil), "apps.example.net")}
	off.get("/api/config")
	off.do("", "POST", "/api/restart", "localhost:8080", jsonHeaders, `{"workload":"frigate"}`)
	off.rpc("tools/list", map[string]any{})
	off.tool("restart", map[string]any{"workload": "frigate"})
	write("exchanges-restart-off.json", off.exchanges)

	down := &recorder{handler: httpapi.NewHandler(nil, nil, cluster.GoldenConsole(raw, true, errors.New("secret detail")))}
	for _, path := range []string{"/healthz", "/readyz", "/api/config", "/api/overview", "/api/links", "/api/apps", "/api/apps/frigate", "/api/pods", "/api/logs?workload=frigate"} {
		down.get(path)
	}
	down.do("", "POST", "/api/restart", "localhost:8080", jsonHeaders, `{"workload":"frigate"}`)
	down.do("", "GET", "/api/logs?workload=frigate", "apps.example.net", nil, "")
	for _, name := range []string{"get_overview", "list_apps", "list_pods"} {
		down.tool(name, map[string]any{})
	}
	down.tool("get_app", map[string]any{"name": "frigate"})
	down.tool("get_logs", map[string]any{"workload": "frigate"})
	down.tool("restart", map[string]any{"workload": "frigate"})
	down.do("policy", "POST", "/mcp", "apps.example.net", mcpHeaders, ping)
	write("exchanges-unavailable.json", down.exchanges)
}
