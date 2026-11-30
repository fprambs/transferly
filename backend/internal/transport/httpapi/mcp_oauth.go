package httpapi

import (
	"encoding/json"
	"errors"
	"mime"
	"net/http"
	"net/url"

	"github.com/fprambs/transferly/internal/core/mcpaccess"
	"github.com/fprambs/transferly/internal/core/ports"
)

// mcpTokenPath is the OAuth token endpoint for the MCP authorization server.
const mcpTokenPath = "/oauth/mcp/token"

// mcpAwareAuthentication keeps MCP machine endpoints outside Transferly session authentication.
func mcpAwareAuthentication(d Deps) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		session := authenticate(d.Auth, d.Vault, d.Logger)(next)
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if d.MCPOAuth != nil && d.Limits.MCPToken != nil && r.Method == http.MethodPost && (r.URL.Path == mcpTokenPath || r.URL.Path == mcpResourcePath) {
				next.ServeHTTP(w, r)
				return
			}
			session.ServeHTTP(w, r)
		})
	}
}

// mcpTokenHandler exchanges MCP grants without using a Transferly browser or terminal session.
func mcpTokenHandler(oauth *mcpaccess.OAuth, limit ports.RateLimiter) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Pragma", "no-cache")
		if ok, _ := limit.Allow("mcp-token:ip:" + clientFrom(r.Context()).IP); !ok {
			writeMCPTokenError(w, http.StatusTooManyRequests, "temporarily_unavailable")
			return
		}
		form, valid := parseMCPTokenForm(w, r)
		if !valid {
			writeMCPTokenError(w, http.StatusBadRequest, "invalid_request")
			return
		}
		var tokens mcpaccess.Tokens
		var err error
		switch form.Get("grant_type") {
		case "authorization_code":
			tokens, err = oauth.Exchange(r.Context(), form.Get("code"), mcpaccess.CodeExchange{
				ClientID: form.Get("client_id"), Resource: form.Get("resource"),
				RedirectURI: form.Get("redirect_uri"), Verifier: form.Get("code_verifier"),
			})
		case "refresh_token":
			tokens, err = oauth.Refresh(r.Context(), form.Get("client_id"), form.Get("resource"), form.Get("refresh_token"))
		default:
			writeMCPTokenError(w, http.StatusBadRequest, "unsupported_grant_type")
			return
		}
		switch {
		case errors.Is(err, mcpaccess.ErrInvalidAuthorization):
			writeMCPTokenError(w, http.StatusBadRequest, "invalid_grant")
		case err != nil:
			writeMCPTokenError(w, http.StatusInternalServerError, "server_error")
		default:
			writeMCPTokenJSON(w, http.StatusOK, map[string]string{
				"access_token": tokens.Access, "refresh_token": tokens.Refresh, "token_type": "Bearer",
			})
		}
	}
}

// parseMCPTokenForm accepts unique OAuth parameters from a bounded form body.
func parseMCPTokenForm(w http.ResponseWriter, r *http.Request) (url.Values, bool) {
	mediaType, _, err := mime.ParseMediaType(r.Header.Get("Content-Type"))
	if err != nil || mediaType != "application/x-www-form-urlencoded" {
		return nil, false
	}
	r.Body = http.MaxBytesReader(w, r.Body, 16<<10)
	if err := r.ParseForm(); err != nil {
		return nil, false
	}
	for _, values := range r.PostForm {
		if len(values) != 1 {
			return nil, false
		}
	}
	return r.PostForm, r.URL.RawQuery == "" && r.PostForm.Get("grant_type") != ""
}

// writeMCPTokenError writes an OAuth error without request credentials or backend details.
func writeMCPTokenError(w http.ResponseWriter, status int, code string) {
	writeMCPTokenJSON(w, status, map[string]string{"error": code})
}

// writeMCPTokenJSON writes an OAuth token response.
func writeMCPTokenJSON(w http.ResponseWriter, status int, body map[string]string) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}
