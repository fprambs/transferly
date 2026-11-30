package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/fprambs/transferly/internal/adapters/clock"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

// mcpTokenTestStore provides controlled responses for token exchanges.
type mcpTokenTestStore struct {
	mcpaccess.TokenStore
	err error
}

// RedeemMCPCode simulates consuming a code.
func (s mcpTokenTestStore) RedeemMCPCode(context.Context, mcpaccess.CodeExchange, string, mcpaccess.Digest, mcpaccess.Digest, mcpaccess.Digest, time.Time) error {
	return s.err
}

// RotateMCPPair simulates rotating a refresh token.
func (s mcpTokenTestStore) RotateMCPPair(context.Context, mcpaccess.OAuthClient, mcpaccess.Digest, mcpaccess.Digest, mcpaccess.Digest, time.Time) error {
	return s.err
}

// mcpTokenTestLimit controls whether requests pass the rate limiter.
type mcpTokenTestLimit bool

// Allow returns the configured decision.
func (l mcpTokenTestLimit) Allow(string) (bool, time.Duration) { return bool(l), time.Second }

// TestMCPTokenEndpoint checks the public form protocol and keeps credentials out of error responses.
func TestMCPTokenEndpoint(t *testing.T) {
	const form = "application/x-www-form-urlencoded"
	const binding = "&client_id=claude&resource=https%3A%2F%2Ffiles.example.invalid%2Fmcp"
	const refresh = "grant_type=refresh_token&refresh_token=private"
	const exchange = "grant_type=authorization_code&code=private&redirect_uri=https%3A%2F%2Fclaude.ai%2Fapi%2Fmcp%2Fauth_callback&code_verifier=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	tests := []struct {
		name, suffix, mediaType, body, code string
		status                              int
		err                                 error
	}{
		{name: "exchange", mediaType: form, body: exchange + binding, status: 200},
		{name: "refresh", mediaType: form, body: refresh + binding, status: 200},
		{name: "wrong resource", mediaType: form, body: refresh + "&client_id=claude&resource=other", code: "invalid_grant", status: 400},
		{name: "replay", mediaType: form, body: refresh + binding, code: "invalid_grant", status: 400, err: mcpaccess.ErrInvalidAuthorization},
		{name: "backend failure", mediaType: form, body: exchange + binding, code: "server_error", status: 500, err: errors.New("private database details")},
		{name: "wrong content type", mediaType: "application/json", body: refresh, code: "invalid_request", status: 400},
		{name: "invalid encoding", mediaType: form, body: "grant_type=%", code: "invalid_request", status: 400},
		{name: "too large", mediaType: form, body: refresh + strings.Repeat("a", 17<<10), code: "invalid_request", status: 400},
		{name: "duplicate", mediaType: form, body: refresh + "&grant_type=authorization_code", code: "invalid_request", status: 400},
		{name: "query parameter", suffix: "?client_id=claude", mediaType: form, body: refresh, code: "invalid_request", status: 400},
		{name: "missing grant", mediaType: form, body: "code=private", code: "invalid_request", status: 400},
		{name: "unsupported", mediaType: form, body: "grant_type=password", code: "unsupported_grant_type", status: 400},
		{name: "limited", mediaType: form, body: refresh + binding, code: "temporarily_unavailable", status: 429},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			oauth := mcpaccess.OAuth{
				Client: mcpaccess.OAuthClient{ID: "claude", Resource: "https://files.example.invalid/mcp"},
				Store:  mcpTokenTestStore{err: test.err}, Clock: clock.System{},
			}
			router := NewRouter(Deps{Logger: slog.Default(), MCPOAuth: &oauth, Limits: Limits{MCPToken: mcpTokenTestLimit(test.status != 429)}})
			r := httptest.NewRequest(http.MethodPost, mcpTokenPath+test.suffix, strings.NewReader(test.body))
			r.Header.Set("Content-Type", test.mediaType)
			r.Header.Set("Authorization", "Bearer unrelated-transferly-session")
			w := httptest.NewRecorder()
			router.ServeHTTP(w, r)
			if w.Code != test.status || w.Header().Get("Cache-Control") != "no-store" || w.Header().Get("Pragma") != "no-cache" || w.Header().Get("Set-Cookie") != "" {
				t.Fatalf("response = %d %v", w.Code, w.Header())
			}
			var body map[string]string
			if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
				t.Fatal(err)
			}
			if test.code != "" {
				if len(body) != 1 || body["error"] != test.code {
					t.Fatal("unexpected OAuth error shape")
				}
			} else if body["access_token"] == "" || body["refresh_token"] == "" || body["token_type"] != "Bearer" {
				t.Fatal("invalid token response")
			}
		})
	}
}

// TestMCPTokenEndpointDisabled verifies that the default router keeps MCP OAuth disabled.
func TestMCPTokenEndpointDisabled(t *testing.T) {
	r := httptest.NewRequest(http.MethodPost, mcpTokenPath, nil)
	w := httptest.NewRecorder()
	NewRouter(Deps{Logger: slog.Default()}).ServeHTTP(w, r)
	if w.Code != http.StatusNotFound {
		t.Fatalf("disabled endpoint = %d", w.Code)
	}
}
