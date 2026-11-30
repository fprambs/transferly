package httpapi_test

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/fprambs/transferly/internal/adapters/clock"
	"github.com/fprambs/transferly/internal/core/auth"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
	"github.com/fprambs/transferly/internal/core/workspace"
	"github.com/fprambs/transferly/internal/transport/httpapi"
)

// TestMCPConsent verifies that an authenticated user grants only explicit, browseable connections.
func TestMCPConsent(t *testing.T) {
	client := mcpaccess.OAuthClient{ID: "claude", Resource: "https://files.example.invalid/mcp"}
	oauth := &mcpaccess.OAuth{Client: client, Clock: clock.System{}}
	var deps *httpapi.Deps
	a := newAPI(t, func(d *httpapi.Deps) {
		deps = d
	})
	d := *deps
	d.MCPOAuth = oauth
	d.MCPApprovals = a.store
	d.Limits.MCPToken = d.Limits.CLIToken
	oauth.Store = a.store
	router := httpapi.NewRouter(d)

	cookie, csrf := a.setup()
	space := a.personal(cookie)
	saved := a.send(http.MethodPost, sitesPath(space), siteBody("<script>alert(1)</script>"), cookie, csrf)
	if saved.Status != http.StatusCreated {
		t.Fatalf("create saved connection = %d", saved.Status)
	}
	savedSite := saved.site(t)
	verifier := strings.Repeat("a", 43)
	challenge, _ := auth.S256Challenge(verifier)
	params := url.Values{
		"client_id": {client.ID}, "resource": {client.Resource}, "redirect_uri": {mcpaccess.ClaudeRedirectURI},
		"response_type": {"code"}, "code_challenge_method": {"S256"}, "code_challenge": {challenge}, "state": {"opaque+state"},
	}
	path := "/oauth/mcp/authorize?" + params.Encode()
	send := func(method, body string, session *http.Cookie) *http.Response {
		t.Helper()
		r := httptest.NewRequest(method, path, strings.NewReader(body))
		r.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		r.Header.Set("Accept-Language", "es")
		if session != nil {
			r.AddCookie(session)
		}
		w := httptest.NewRecorder()
		router.ServeHTTP(w, r)
		result := w.Result()
		t.Cleanup(func() { _ = result.Body.Close() })
		return result
	}
	page := send(http.MethodGet, "", cookie)
	document, err := io.ReadAll(page.Body)
	if err != nil || page.StatusCode != 200 || !strings.Contains(string(document), "Aprobar selección") ||
		!strings.Contains(string(document), "&lt;script&gt;") || strings.Contains(string(document), "<script>") ||
		strings.Contains(string(document), "8.8.8.8") {
		t.Fatalf("unexpected consent page status %d, error %v", page.StatusCode, err)
	}
	target := space.String() + "/" + savedSite.Id.String()
	form := func(token, selection string) string {
		return url.Values{"csrf": {token}, "target": {selection}}.Encode()
	}
	for _, denied := range []struct {
		body    string
		session *http.Cookie
		status  int
	}{
		{form(csrf, target), nil, 401},
		{form("wrong", target), cookie, 403},
		{form(csrf, "malformed"), cookie, 400},
		{form(csrf, uuid.NewString()+"/"+savedSite.Id.String()), cookie, 403},
	} {
		result := send(http.MethodPost, denied.body, denied.session)
		if result.StatusCode != denied.status || result.Header.Get("Location") != "" {
			t.Fatalf("unexpected denied approval status %d, want %d", result.StatusCode, denied.status)
		}
	}
	result := send(http.MethodPost, form(csrf, target), cookie)
	callback, err := url.Parse(result.Header.Get("Location"))
	if err != nil || result.StatusCode != 303 || callback.Scheme+"://"+callback.Host+callback.Path != mcpaccess.ClaudeRedirectURI ||
		callback.Query().Get("state") != "opaque+state" || callback.Query().Get("iss") != "https://files.example.invalid" {
		t.Fatalf("unexpected consent callback status %d, error %v", result.StatusCode, err)
	}
	tokens, err := oauth.Exchange(t.Context(), callback.Query().Get("code"), mcpaccess.CodeExchange{
		ClientID: client.ID, Resource: client.Resource, RedirectURI: mcpaccess.ClaudeRedirectURI, Verifier: verifier,
	})
	if err != nil {
		t.Fatal(err)
	}
	grant, err := oauth.VerifyAccess(t.Context(), tokens.Access)
	if err != nil {
		t.Fatal(err)
	}
	scope, err := a.store.MCPLinkScope(t.Context(), grant.LinkID, grant.UserID, grant.ClientID)
	if err != nil {
		t.Fatal(err)
	}
	check := func(context.Context, uuid.UUID, mcpaccess.Target, workspace.Action) error { return nil }
	if err := scope.Authorize(t.Context(), mcpaccess.Target{WorkspaceID: space, SiteID: savedSite.Id}, check); err != nil {
		t.Fatal(err)
	}
	if err := scope.Authorize(t.Context(), mcpaccess.Target{WorkspaceID: space, SiteID: uuid.New()}, check); err != mcpaccess.ErrUnavailable {
		t.Fatal("unselected site was in scope")
	}
}
