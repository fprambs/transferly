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

	"github.com/fprambs/transferly/internal/adapters/store/postgres"
	"github.com/fprambs/transferly/internal/adapters/store/postgres/db"
	"github.com/fprambs/transferly/internal/adapters/store/postgres/pgtest"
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
	if err := store.RevokeMCPLink(ctx, link, user); err != nil {
		t.Fatal(err)
	}
	if _, err := queries.ConsumeMCPAuthorizationCode(ctx, exchange); !errors.Is(err, pgx.ErrNoRows) {
		t.Fatalf("revoked exchange: %v", err)
	}
	if removed, err := queries.DeleteExpiredMCPAuthorizationCodes(ctx, code.ExpiresAt); err != nil || removed != 1 {
		t.Fatalf("expiry cleanup: %d, %v", removed, err)
	}
}
