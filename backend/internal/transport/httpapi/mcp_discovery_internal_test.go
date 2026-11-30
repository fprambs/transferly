package httpapi

import (
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"net/url"
	"reflect"
	"strings"
	"testing"

	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

// TestMCPIssuerDiscovery verifies that discovery advertises the canonical origin and registered flows.
func TestMCPIssuerDiscovery(t *testing.T) {
	const origin = "https://files.example.invalid"
	d := Deps{Logger: slog.Default()}
	r := httptest.NewRequest(http.MethodGet, "https://untrusted.example.invalid"+mcpIssuerMetadataPath, nil)
	w := httptest.NewRecorder()
	NewRouter(d).ServeHTTP(w, r)
	if w.Code != http.StatusNotFound {
		t.Fatalf("disabled discovery status = %d", w.Code)
	}
	d.MCPOAuth = &mcpaccess.OAuth{Client: mcpaccess.OAuthClient{ID: "claude", Resource: origin + mcpResourcePath}}
	d.Limits.MCPToken = mcpTokenTestLimit(true)
	w = httptest.NewRecorder()
	NewRouter(d).ServeHTTP(w, r)
	var document map[string]any
	want := map[string]any{
		"issuer":                                origin,
		"authorization_endpoint":                origin + mcpAuthorizePath,
		"token_endpoint":                        origin + mcpTokenPath,
		"response_types_supported":              []any{"code"},
		"grant_types_supported":                 []any{"authorization_code", "refresh_token"},
		"code_challenge_methods_supported":      []any{"S256"},
		"token_endpoint_auth_methods_supported": []any{"none"},
	}
	if err := json.Unmarshal(w.Body.Bytes(), &document); err != nil || w.Code != http.StatusOK ||
		w.Header().Get("Content-Type") != "application/json" || !reflect.DeepEqual(document, want) {
		t.Fatalf("unexpected issuer metadata: %v, %v", document, err)
	}
}

// TestMCPAuthorizeEntry rejects invalid requests locally before the browser consent flow.
func TestMCPAuthorizeEntry(t *testing.T) {
	client := mcpaccess.OAuthClient{ID: "claude", Resource: "https://files.example.invalid/mcp"}
	router := NewRouter(Deps{Logger: slog.Default(), MCPOAuth: &mcpaccess.OAuth{Client: client}, Limits: Limits{MCPToken: mcpTokenTestLimit(true)}})
	valid := url.Values{
		"client_id":             {client.ID},
		"redirect_uri":          {mcpaccess.ClaudeRedirectURI},
		"resource":              {client.Resource},
		"response_type":         {"code"},
		"code_challenge":        {strings.Repeat("A", 43)},
		"code_challenge_method": {"S256"},
		"state":                 {"private-state"},
	}.Encode()
	for _, test := range []struct {
		name, query string
		status      int
	}{
		{"valid request", valid, 303},
		{"invalid query encoding", "state=%", 400},
		{"oversized query", valid + "&extra=" + strings.Repeat("a", 8192), 400},
		{"duplicate state", valid + "&state=private-state", 400},
		{"callback suffix", strings.Replace(valid, url.QueryEscape(mcpaccess.ClaudeRedirectURI), url.QueryEscape(mcpaccess.ClaudeRedirectURI+"/other"), 1), 400},
		{"foreign resource", strings.Replace(valid, url.QueryEscape(client.Resource), url.QueryEscape(client.Resource+"/other"), 1), 400},
		{"foreign client", strings.Replace(valid, "client_id=claude", "client_id=other", 1), 400},
		{"plain challenge", strings.Replace(valid, "method=S256", "method=plain", 1), 400},
		{"missing state", strings.Replace(valid, "state=private-state", "state=", 1), 400},
	} {
		t.Run(test.name, func(t *testing.T) {
			w := httptest.NewRecorder()
			router.ServeHTTP(w, httptest.NewRequest(http.MethodGet, mcpAuthorizePath+"?"+test.query, nil))
			if w.Code != test.status || (test.status != 303 && w.Header().Get("Location") != "") || w.Header().Get("Cache-Control") != "no-store" ||
				w.Header().Get("Referrer-Policy") != "no-referrer" || strings.Contains(w.Body.String(), "private-state") {
				t.Fatalf("unexpected authorization response status %d", w.Code)
			}
		})
	}
}
