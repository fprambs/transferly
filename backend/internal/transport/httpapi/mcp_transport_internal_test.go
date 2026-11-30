package httpapi

import (
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/fprambs/transferly/internal/adapters/clock"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

// TestMCPTransport exercises the authenticated Streamable HTTP lifecycle and method allowlist.
func TestMCPTransport(t *testing.T) {
	const origin = "https://files.example.invalid"
	oauth := mcpaccess.OAuth{
		Client: mcpaccess.OAuthClient{ID: "claude", Resource: origin + mcpResourcePath},
		Store:  mcpAccessTestStore{}, Clock: clock.System{},
	}
	router := NewRouter(Deps{Logger: slog.Default(), AllowedOrigins: []string{origin}, MCPOAuth: &oauth, Limits: Limits{MCPToken: mcpTokenTestLimit(true)}})
	const ping = `{"jsonrpc":"2.0","id":1,"method":"ping"}`
	for _, test := range []struct {
		name, method, body, version, content, want string
		origins                                    []string
		status                                     int
	}{
		{name: "initialize", body: `{"jsonrpc":"2.0","id":"i","method":"initialize","params":{"protocolVersion":"2025-06-18"}}`, want: `"protocolVersion":"2025-06-18"`, status: 200},
		{name: "negotiate", body: `{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"future"}}`, want: `"protocolVersion":"2025-11-25"`, status: 200},
		{name: "initialize without version", body: `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}`, want: `"code":-32602`, status: 200},
		{name: "initialized", body: `{"jsonrpc":"2.0","method":"notifications/initialized"}`, status: 202},
		{name: "cancelled", body: `{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}`, status: 202},
		{name: "ping", body: ping, version: "2025-03-26", origins: []string{origin}, want: `"result":{}`, status: 200},
		{name: "tools", body: `{"jsonrpc":"2.0","id":1,"method":"tools/list"}`, want: `"tools":[]`, status: 200},
		{name: "no tool calls", body: `{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"private-data"}}`, want: `"code":-32601`, status: 200},
		{name: "unknown notification", body: `{"jsonrpc":"2.0","method":"unknown"}`, status: 400},
		{name: "unknown version", body: ping, version: "invalid", status: 400},
		{name: "invalid version field", body: `{"jsonrpc":"1.0","id":1,"method":"ping"}`, status: 400},
		{name: "invalid id", body: `{"jsonrpc":"2.0","id":null,"method":"ping"}`, status: 400},
		{name: "negative id", body: `{"jsonrpc":"2.0","id":-1,"method":"ping"}`, want: `"id":-1`, status: 200},
		{name: "empty method", body: `{"jsonrpc":"2.0","id":1}`, status: 400},
		{name: "batch", body: "[" + ping + "]", status: 400},
		{name: "trailing data", body: ping + ping, status: 400},
		{name: "oversized", body: strings.Repeat(" ", 64<<10) + ping, status: 400},
		{name: "wrong content type", body: ping, content: "text/plain", status: 415},
		{name: "SSE disabled", method: http.MethodGet, status: 405},
		{name: "foreign origin", method: http.MethodGet, origins: []string{"https://other.example.invalid"}, status: 403},
		{name: "duplicate origin", method: http.MethodGet, origins: []string{origin, origin}, status: 403},
	} {
		t.Run(test.name, func(t *testing.T) {
			method := test.method
			if method == "" {
				method = http.MethodPost
			}
			r := httptest.NewRequest(method, mcpResourcePath, strings.NewReader(test.body))
			content := test.content
			if content == "" {
				content = "application/json"
			}
			r.Header.Set("Content-Type", content)
			r.Header.Set("Accept", "application/json, text/event-stream")
			r.Header.Set("Authorization", "Bearer active")
			r.Header.Set("MCP-Protocol-Version", test.version)
			for _, origin := range test.origins {
				r.Header.Add("Origin", origin)
			}
			w := httptest.NewRecorder()
			router.ServeHTTP(w, r)
			if w.Code != test.status || w.Header().Get("Mcp-Session-Id") != "" {
				t.Fatalf("unexpected response status %d, want %d", w.Code, test.status)
			}
			if test.want != "" {
				if w.Header().Get("Content-Type") != "application/json" || !json.Valid(w.Body.Bytes()) || !strings.Contains(w.Body.String(), test.want) || strings.Contains(w.Body.String(), "private-data") {
					t.Fatalf("unexpected JSON-RPC response %s", w.Body.String())
				}
			} else if w.Body.Len() != 0 {
				t.Fatal("unexpected response body")
			}
		})
	}
}
