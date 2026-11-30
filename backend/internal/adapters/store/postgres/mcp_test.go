package postgres_test

import (
	"context"
	"crypto/sha256"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/fprambs/transferly/internal/adapters/clock"
	"github.com/fprambs/transferly/internal/adapters/store/postgres"
	"github.com/fprambs/transferly/internal/adapters/store/postgres/db"
	"github.com/fprambs/transferly/internal/adapters/store/postgres/pgtest"
	"github.com/fprambs/transferly/internal/core/auth"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
	"github.com/fprambs/transferly/internal/core/workspace"
)

// TestMCPLinks verifies atomic approval and that ownership, client identity and revocation restrict reads.
func TestMCPLinks(t *testing.T) {
	ctx := t.Context()
	store, err := postgres.Open(ctx, pgtest.MigratedDatabase(t))
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	user, workspaceID, site, link := uuid.New(), uuid.New(), uuid.New(), uuid.New()
	execute := func(query string, args ...any) {
		t.Helper()
		if _, err := store.DB().Exec(ctx, query, args...); err != nil {
			t.Fatal(err)
		}
	}
	execute(`INSERT INTO users (id, email, password_hash) VALUES ($1, 'owner@example.invalid', 'x')`, user)
	execute(`INSERT INTO workspaces (id, owner_id, kind, name) VALUES ($1, $2, 'personal', 'Personal')`, workspaceID, user)
	execute(`INSERT INTO sites (id, workspace_id, name, connector) VALUES ($1, $2, 'Existing', 'sftp')`, site, workspaceID)
	target := mcpaccess.Target{WorkspaceID: workspaceID, SiteID: site}
	if err := store.CreateMCPLink(ctx, link, user, "claude", nil); err != mcpaccess.ErrUnavailable {
		t.Fatalf("empty scope: %v", err)
	}
	if err := store.CreateMCPLink(ctx, link, user, "claude", []mcpaccess.Target{target, {WorkspaceID: uuid.New(), SiteID: site}}); err == nil {
		t.Fatal("invalid target did not reject the transaction")
	}
	if _, err := store.MCPLinkScope(ctx, link, user, "claude"); err != mcpaccess.ErrUnavailable {
		t.Fatalf("partial link survived rollback: %v", err)
	}
	if err := store.CreateMCPLink(ctx, link, user, "claude", []mcpaccess.Target{target}); err != nil {
		t.Fatal(err)
	}
	if err := store.CreateMCPLink(ctx, link, user, "claude", []mcpaccess.Target{target}); err == nil {
		t.Fatal("duplicate link was accepted")
	}
	scope, err := store.MCPLinkScope(ctx, link, user, "claude")
	if err != nil {
		t.Fatal(err)
	}
	if err := scope.Authorize(ctx, target, func(context.Context, uuid.UUID, mcpaccess.Target, workspace.Action) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := store.MCPLinkScope(ctx, link, user, "other"); err != mcpaccess.ErrUnavailable {
		t.Fatalf("wrong client: %v", err)
	}
	if err := store.RevokeMCPLink(ctx, link, uuid.New()); err != mcpaccess.ErrUnavailable {
		t.Fatalf("wrong owner: %v", err)
	}
	if err := store.RevokeMCPLink(ctx, link, user); err != nil {
		t.Fatal(err)
	}
	if _, err := store.MCPLinkScope(ctx, link, user, "claude"); err != mcpaccess.ErrUnavailable {
		t.Fatalf("revoked link: %v", err)
	}
	store.Close()
	if err := store.CreateMCPLink(ctx, link, user, "claude", []mcpaccess.Target{target}); err == nil {
		t.Fatal("closed database accepted a link")
	}
	if _, err := store.MCPLinkScope(ctx, link, user, "claude"); err == nil {
		t.Fatal("closed database returned a scope")
	}
	if err := store.RevokeMCPLink(ctx, link, user); err == nil {
		t.Fatal("closed database accepted a revocation")
	}
}

// TestMCPAuthorizationCodes checks that failed exchanges leave the code usable and concurrent exchanges consume it once.
func TestMCPAuthorizationCodes(t *testing.T) {
	ctx := t.Context()
	store, err := postgres.Open(ctx, pgtest.MigratedDatabase(t))
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	user, link := uuid.New(), uuid.New()
	if _, err := store.DB().Exec(ctx, `INSERT INTO users (id, email, password_hash) VALUES ($1, 'code@example.invalid', 'x')`, user); err != nil {
		t.Fatal(err)
	}
	queries := db.New(store.DB())
	if err := queries.InsertMCPLink(ctx, db.InsertMCPLinkParams{ID: link, UserID: user, ClientID: "claude"}); err != nil {
		t.Fatal(err)
	}
	now := time.Now().UTC().Truncate(time.Second)
	hash := sha256.Sum256([]byte("synthetic code"))
	code := db.InsertMCPAuthorizationCodeParams{
		CodeHash: hash[:], LinkID: link, Resource: "https://files.example.invalid/mcp",
		RedirectUri: mcpaccess.ClaudeRedirectURI, Challenge: strings.Repeat("A", 43), ExpiresAt: now.Add(5 * time.Minute),
	}
	if err := queries.InsertMCPAuthorizationCode(ctx, code); err != nil {
		t.Fatal(err)
	}
	exchange := db.ConsumeMCPAuthorizationCodeParams{
		CodeHash: hash[:], ClientID: "claude", Resource: code.Resource,
		RedirectUri: code.RedirectUri, Challenge: code.Challenge, ExchangedAt: now,
	}
	wrong := exchange
	wrong.Challenge = strings.Repeat("B", 43)
	if _, err := queries.ConsumeMCPAuthorizationCode(ctx, wrong); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("wrong challenge: %v", err)
	}
	results := make(chan error, 2)
	for range 2 {
		go func() {
			id, err := queries.ConsumeMCPAuthorizationCode(ctx, exchange)
			if err == nil && id != link {
				err = errors.New("exchange returned the wrong link")
			}
			results <- err
		}()
	}
	first, second := <-results, <-results
	if !((first == nil && errors.Is(second, pgx.ErrNoRows)) || (second == nil && errors.Is(first, pgx.ErrNoRows))) {
		t.Fatalf("concurrent exchange: %v, %v", first, second)
	}
	if err := queries.InsertMCPAuthorizationCode(ctx, code); err != nil {
		t.Fatal(err)
	}
	expired := exchange
	expired.ExchangedAt = code.ExpiresAt
	if _, err := queries.ConsumeMCPAuthorizationCode(ctx, expired); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("expired exchange: %v", err)
	}
	access, refresh := sha256.Sum256([]byte("access")), sha256.Sum256([]byte("refresh"))
	if _, err := store.DB().Exec(ctx, `UPDATE mcp_links SET created_at = $2 WHERE id = $1`, link, now.Add(-31*24*time.Hour)); err != nil {
		t.Fatal(err)
	}
	if _, err := store.ExchangeMCPAuthorizationCode(ctx, exchange, access, refresh); err != mcpaccess.ErrUnavailable {
		t.Fatalf("expired link issued tokens: %v", err)
	}
	if _, err := store.DB().Exec(ctx, `UPDATE mcp_links SET created_at = $2 WHERE id = $1`, link, now); err != nil {
		t.Fatal(err)
	}
	if id, err := store.ExchangeMCPAuthorizationCode(ctx, exchange, access, refresh); err != nil || id != link {
		t.Fatalf("token exchange: %v, %v", id, err)
	}
	if err := queries.InsertMCPAuthorizationCode(ctx, code); err != nil {
		t.Fatal(err)
	}
	if _, err := store.ExchangeMCPAuthorizationCode(ctx, exchange, access, refresh); err == nil {
		t.Fatal("duplicate token hashes accepted")
	}
	nextAccess, nextRefresh := sha256.Sum256([]byte("next access")), sha256.Sum256([]byte("next refresh"))
	rotation := db.RotateMCPTokenPairParams{
		AccessHash: nextAccess[:], RefreshHash: nextRefresh[:], PreviousHash: refresh[:],
		Resource: exchange.Resource, ClientID: exchange.ClientID, IssuedAt: now.Add(time.Minute),
	}
	if id, err := queries.RotateMCPTokenPair(ctx, rotation); err != nil || id != link {
		t.Fatalf("rotation: %v, %v", id, err)
	}
	if _, err := queries.RotateMCPTokenPair(ctx, rotation); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("replayed refresh: %v", err)
	}
	check := db.ActiveMCPAccessTokenParams{AccessHash: nextAccess[:], Resource: exchange.Resource, CheckedAt: now.Add(time.Minute)}
	if token, err := queries.ActiveMCPAccessToken(ctx, check); err != nil || token.UserID != user {
		t.Fatalf("rotated access: %v, %v", token, err)
	}
	check.AccessHash = access[:]
	if _, err := queries.ActiveMCPAccessToken(ctx, check); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("replaced access: %v", err)
	}
	if _, err := queries.ConsumeMCPAuthorizationCode(ctx, exchange); err != nil {
		t.Fatalf("failed issuance consumed its code: %v", err)
	}
	if err := queries.InsertMCPAuthorizationCode(ctx, code); err != nil {
		t.Fatal(err)
	}
	if err := store.RevokeMCPLink(ctx, link, user); err != nil {
		t.Fatal(err)
	}
	if _, err := queries.ConsumeMCPAuthorizationCode(ctx, exchange); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("revoked exchange: %v", err)
	}
	check.AccessHash = nextAccess[:]
	if _, err := queries.ActiveMCPAccessToken(ctx, check); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("access after revocation: %v", err)
	}
	if removed, err := queries.DeleteExpiredMCPAuthorizationCodes(ctx, code.ExpiresAt); err != nil || removed != 1 {
		t.Fatalf("expiry cleanup: %d, %v", removed, err)
	}
	if _, err := store.ExchangeMCPAuthorizationCode(ctx, exchange, access, refresh); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("missing code issued tokens: %v", err)
	}
	store.Close()
	if _, err := store.ExchangeMCPAuthorizationCode(ctx, exchange, access, refresh); err == nil {
		t.Fatal("closed database issued tokens")
	}
}

// TestMCPOAuth checks credential issuance, PKCE and rotation against PostgreSQL.
func TestMCPOAuth(t *testing.T) {
	ctx := t.Context()
	store, err := postgres.Open(ctx, pgtest.MigratedDatabase(t))
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	user, link := uuid.New(), uuid.New()
	if _, err := store.DB().Exec(ctx, `INSERT INTO users (id, email, password_hash) VALUES ($1, 'oauth@example.invalid', 'x')`, user); err != nil {
		t.Fatal(err)
	}
	queries := db.New(store.DB())
	client := mcpaccess.OAuthClient{ID: "claude", Resource: "https://files.example.invalid/mcp"}
	if err := queries.InsertMCPLink(ctx, db.InsertMCPLinkParams{ID: link, UserID: user, ClientID: client.ID}); err != nil {
		t.Fatal(err)
	}
	oauth := mcpaccess.OAuth{Client: client, Store: store, Clock: clock.System{}}
	verifier := strings.Repeat("a", 43)
	challenge, _ := auth.S256Challenge(verifier)
	request := mcpaccess.AuthorizationRequest{
		ClientID: client.ID, Resource: client.Resource, RedirectURI: mcpaccess.ClaudeRedirectURI,
		ResponseType: "code", ChallengeMethod: "S256", Challenge: challenge, State: "state",
	}
	invalid := request
	invalid.State = ""
	if code, err := oauth.Approve(ctx, link, invalid); code != "" || err != mcpaccess.ErrInvalidAuthorization {
		t.Fatal("invalid approval returned a code or unexpected error")
	}
	if code, err := oauth.Approve(ctx, uuid.New(), request); code != "" || err == nil {
		t.Fatal("missing link returned a code or no error")
	}
	code, err := oauth.Approve(ctx, link, request)
	if err != nil || code == "" {
		t.Fatal("valid approval failed", err)
	}
	reject := func(tokens mcpaccess.Tokens, err error) {
		t.Helper()
		if tokens != (mcpaccess.Tokens{}) || err != mcpaccess.ErrInvalidAuthorization {
			t.Fatal("invalid grant returned credentials or unexpected error")
		}
	}
	exchange := mcpaccess.CodeExchange{ClientID: client.ID, Resource: client.Resource, RedirectURI: request.RedirectURI}
	for _, wrong := range []string{"short", strings.Repeat("b", 43)} {
		exchange.Verifier = wrong
		reject(oauth.Exchange(ctx, code, exchange))
	}
	exchange.Verifier = verifier
	first, err := oauth.Exchange(ctx, code, exchange)
	if err != nil || first.Access == "" || first.Refresh == "" || first.Access == first.Refresh {
		t.Fatal("code exchange failed", err)
	}
	reject(oauth.Exchange(ctx, code, exchange))
	reject(oauth.Refresh(ctx, client.ID, client.Resource+"/other", first.Refresh))
	second, err := oauth.Refresh(ctx, client.ID, client.Resource, first.Refresh)
	if err != nil || second.Access == "" || second.Refresh == "" || second.Access == first.Access || second.Refresh == first.Refresh {
		t.Fatal("refresh rotation failed", err)
	}
	reject(oauth.Refresh(ctx, client.ID, client.Resource, first.Refresh))
	grant, err := oauth.VerifyAccess(ctx, second.Access)
	if err != nil || grant.LinkID != link || grant.UserID != user || grant.ClientID != client.ID {
		t.Fatal("rotated access token did not resolve to its link", err)
	}
	if _, err := oauth.VerifyAccess(ctx, first.Access); err != mcpaccess.ErrInvalidAuthorization {
		t.Fatal("rotated-out access token was accepted", err)
	}
	hash := sha256.Sum256([]byte(second.Access))
	check := db.ActiveMCPAccessTokenParams{AccessHash: hash[:], Resource: client.Resource, CheckedAt: oauth.Clock.Now()}
	if token, err := queries.ActiveMCPAccessToken(ctx, check); err != nil || token.UserID != user {
		t.Fatal("access digest lookup failed", err)
	}
	check.AccessHash = []byte(second.Access)
	if _, err := queries.ActiveMCPAccessToken(ctx, check); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatal("raw credential returned a token or unexpected error")
	}
	if err := store.RevokeMCPLink(ctx, link, user); err != nil {
		t.Fatal(err)
	}
	if _, err := oauth.VerifyAccess(ctx, second.Access); err != mcpaccess.ErrInvalidAuthorization {
		t.Fatal("revoked access token was accepted", err)
	}
}
