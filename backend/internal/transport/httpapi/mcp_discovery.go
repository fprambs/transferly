package httpapi

import (
	"encoding/json"
	"net/http"
	"net/url"
	"strings"

	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

const (
	// mcpIssuerMetadataPath is the discovery path defined by RFC 8414.
	mcpIssuerMetadataPath = "/.well-known/oauth-authorization-server"
	// mcpAuthorizePath is the browser entry point for an MCP authorization request.
	mcpAuthorizePath = "/oauth/mcp/authorize"
)

// mcpIssuerMetadata advertises the configured issuer and supported public-client grant flows.
func mcpIssuerMetadata(client mcpaccess.OAuthClient) http.HandlerFunc {
	issuer := strings.TrimSuffix(client.Resource, mcpResourcePath)
	return func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"issuer":                                issuer,
			"authorization_endpoint":                issuer + mcpAuthorizePath,
			"token_endpoint":                        issuer + mcpTokenPath,
			"response_types_supported":              []string{"code"},
			"grant_types_supported":                 []string{"authorization_code", "refresh_token"},
			"code_challenge_methods_supported":      []string{"S256"},
			"token_endpoint_auth_methods_supported": []string{"none"},
		})
	}
}

// mcpAuthorizeEntry validates the browser request before handing it to consent.
func mcpAuthorizeEntry(client mcpaccess.OAuthClient) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Referrer-Policy", "no-referrer")
		if err := validateMCPAuthorizeQuery(client, r.URL.RawQuery); err != nil {
			writeMCPTokenError(w, http.StatusBadRequest, "invalid_request")
			return
		}
		w.WriteHeader(http.StatusNotImplemented)
	}
}

// validateMCPAuthorizeQuery parses unique parameters and checks the preregistered authorization binding.
func validateMCPAuthorizeQuery(client mcpaccess.OAuthClient, query string) error {
	if len(query) > 8<<10 {
		return mcpaccess.ErrInvalidAuthorization
	}
	values, err := url.ParseQuery(query)
	if err != nil {
		return mcpaccess.ErrInvalidAuthorization
	}
	for _, entries := range values {
		if len(entries) != 1 {
			return mcpaccess.ErrInvalidAuthorization
		}
	}
	return client.Validate(mcpaccess.AuthorizationRequest{
		ClientID: values.Get("client_id"), RedirectURI: values.Get("redirect_uri"),
		Resource: values.Get("resource"), ResponseType: values.Get("response_type"),
		Challenge: values.Get("code_challenge"), ChallengeMethod: values.Get("code_challenge_method"),
		State: values.Get("state"),
	})
}
