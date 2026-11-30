package httpapi

import (
	"context"
	"crypto/sha256"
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

// mcpAccessTestStore models access grants for the configured resource.
type mcpAccessTestStore struct {
	mcpaccess.TokenStore
}

// FindMCPAccess resolves test digests for the canonical resource.
func (mcpAccessTestStore) FindMCPAccess(_ context.Context, resource string, digest mcpaccess.Digest, _ time.Time) (mcpaccess.AccessGrant, error) {
	if resource != "https://files.example.invalid/mcp" {
		return mcpaccess.AccessGrant{}, mcpaccess.ErrInvalidAuthorization
	}
	switch digest {
	case sha256.Sum256([]byte("active")):
		return mcpaccess.AccessGrant{ClientID: "claude"}, nil
	case sha256.Sum256([]byte("foreign")):
		return mcpaccess.AccessGrant{ClientID: "other"}, nil
	case sha256.Sum256([]byte("offline")):
		return mcpaccess.AccessGrant{}, errors.New("database unavailable")
	default:
		return mcpaccess.AccessGrant{}, mcpaccess.ErrInvalidAuthorization
	}
}

// TestMCPResourceBoundary checks discovery and bearer enforcement through the router.
func TestMCPResourceBoundary(t *testing.T) {
	const origin = "https://files.example.invalid"
	oauth := mcpaccess.OAuth{
		Client: mcpaccess.OAuthClient{ID: "claude", Resource: origin + "/mcp"},
		Store:  mcpAccessTestStore{}, Clock: clock.System{},
	}
	router := NewRouter(Deps{Logger: slog.Default(), MCPOAuth: &oauth, Limits: Limits{MCPToken: mcpTokenTestLimit(true)}})
	w := httptest.NewRecorder()
	router.ServeHTTP(w, httptest.NewRequest(http.MethodGet, mcpResourceMetadataPath, nil))
	var document struct {
		Resource             string
		AuthorizationServers []string `json:"authorization_servers"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &document); err != nil || w.Code != 200 ||
		document.Resource != origin+"/mcp" || len(document.AuthorizationServers) != 1 || document.AuthorizationServers[0] != origin {
		t.Fatal("invalid protected resource metadata")
	}
	for _, test := range []struct {
		name    string
		headers []string
		status  int
	}{
		{"query token only", nil, 401},
		{"wrong scheme", []string{"Basic active"}, 401},
		{"merged headers", []string{"Bearer active,foreign"}, 401},
		{"duplicate headers", []string{"Bearer active", "Bearer active"}, 401},
		{"oversized token", []string{"Bearer " + strings.Repeat("a", 257)}, 401},
		{"unknown token", []string{"Bearer unknown"}, 401},
		{"different client", []string{"Bearer foreign"}, 401},
		{"store offline", []string{"Bearer offline"}, 503},
		{"active", []string{"bearer active"}, 501},
	} {
		t.Run(test.name, func(t *testing.T) {
			r := httptest.NewRequest(http.MethodPost, mcpResourcePath+"?access_token=active", nil)
			for _, header := range test.headers {
				r.Header.Add("Authorization", header)
			}
			w := httptest.NewRecorder()
			router.ServeHTTP(w, r)
			if w.Code != test.status || w.Body.Len() != 0 || w.Header().Get("Cache-Control") != "no-store" {
				t.Fatalf("unexpected response status %d", w.Code)
			}
			want := ""
			if test.status == 401 {
				want = "Bearer resource_metadata=\"" + origin + mcpResourceMetadataPath + "\""
				if len(test.headers) > 0 {
					want += ", error=\"invalid_token\""
				}
			}
			if w.Header().Get("WWW-Authenticate") != want {
				t.Fatal("unexpected bearer challenge")
			}
		})
	}
}
