package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"
	"strings"

	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

const (
	// mcpResourcePath is the canonical path of the MCP transport.
	mcpResourcePath = "/mcp"
	// mcpResourceMetadataPath is the resource-specific discovery path defined by RFC 9728.
	mcpResourceMetadataPath = "/.well-known/oauth-protected-resource" + mcpResourcePath
)

// mcpResourceMetadata advertises the configured resource and its authorization server.
func mcpResourceMetadata(client mcpaccess.OAuthClient) http.HandlerFunc {
	return func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"resource":                 client.Resource,
			"authorization_servers":    []string{strings.TrimSuffix(client.Resource, mcpResourcePath)},
			"bearer_methods_supported": []string{"header"},
		})
	}
}

// mcpResourceHandler checks the bearer token at the MCP transport boundary.
func mcpResourceHandler(d Deps) http.HandlerFunc {
	oauth := d.MCPOAuth
	origin := strings.TrimSuffix(oauth.Client.Resource, mcpResourcePath)
	metadata := origin + mcpResourceMetadataPath
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		origins := r.Header.Values("Origin")
		if len(origins) > 1 || len(origins) == 1 && origins[0] != origin {
			w.WriteHeader(http.StatusForbidden)
			return
		}
		token := mcpBearer(r.Header.Values("Authorization"))
		grant, err := oauth.VerifyAccess(r.Context(), token)
		switch {
		case errors.Is(err, mcpaccess.ErrInvalidAuthorization):
			challenge := "Bearer resource_metadata=\"" + metadata + "\""
			if len(r.Header.Values("Authorization")) != 0 {
				challenge += ", error=\"invalid_token\""
			}
			w.Header().Set("WWW-Authenticate", challenge)
			w.WriteHeader(http.StatusUnauthorized)
		case err != nil:
			w.WriteHeader(http.StatusServiceUnavailable)
		default:
			serveMCPMessage(w, r, mcpTools{deps: d, grant: grant, token: token})
		}
	}
}

// mcpBearer extracts a single Authorization header carrying an opaque bearer token.
func mcpBearer(headers []string) string {
	if len(headers) != 1 {
		return ""
	}
	fields := strings.Fields(headers[0])
	if len(fields) != 2 || !strings.EqualFold(fields[0], "Bearer") || strings.Contains(fields[1], ",") {
		return ""
	}
	return fields[1]
}
