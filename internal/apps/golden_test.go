package apps

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"k8s.io/apimachinery/pkg/apis/meta/v1/unstructured"
)

func TestGoldenRoutes(t *testing.T) {
	dir := os.Getenv("GOLDEN_DIR")
	if dir == "" {
		t.Skip("GOLDEN_DIR not set")
	}
	routes := &unstructured.UnstructuredList{Items: []unstructured.Unstructured{
		route("apps", "files-http", []string{"*.example.test", "files.example.test", "files.other.test", "files.example.test"}, map[string]string{
			"homelab-launcher/name":         "File Browser",
			"homelab-launcher/description":  "Shared files",
			"homelab-launcher/group":        "Tools",
			"homelab-launcher/icon":         "mdi-folder",
			"unrelated.example.test/secret": "never expose this",
		}),
		route("apps", "calendar-http", []string{"calendar.example.org"}, nil),
		route("apps", "launcher-http", []string{"launcher.example.test"}, nil),
		route("apps", "hidden-http", []string{"hidden.example.test"}, map[string]string{"homelab-launcher/enabled": " FaLsE "}),
		route("apps", "invalid-http", []string{"", "*.example.test", "https://invalid.example.test", "bad_host.example.test", "-invalid.example.test"}, nil),
		route("apps", "hostless-http", nil, nil),
		route("other", "both-http", []string{"both.example.test"}, map[string]string{
			"homelab-console/name": "  New Name ", "homelab-launcher/name": "Old Name",
			"homelab-console/group": "   ", "homelab-launcher/group": "Legacy", "homelab-console/enabled": "true", "homelab-launcher/enabled": "false",
		}),
		route("other", "my_multi-word--route-http", []string{"UPPER.example.test", "ok.example.test", "a..b", "1.2.3.4", "x-.example.test", "ünï.example.test"}, map[string]string{"homelab-console/description": "  kept as is  "}),
		route("zeta", "calendar-http", []string{"calendar2.example.org"}, map[string]string{"homelab-console/name": "calendar"}),
		route("alpha", "-http", []string{"dash.example.test"}, nil),
		route("alpha", "plain", []string{"plain.example.test", "plain.example.test", "second.example.test"}, map[string]string{"homelab-console/icon": "plain"}),
	}}
	write := func(name string, value any) {
		data, err := json.MarshalIndent(value, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, name), append(data, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("routes.json", routes)
	write("links.json", normalizeRoutes(routes))
}
