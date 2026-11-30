package postgres

import (
	"context"
	"errors"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/fprambs/transferly/internal/adapters/store/postgres/db"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

// CreateMCPLink stores an approved link and all its targets in one transaction.
func (s *Store) CreateMCPLink(ctx context.Context, id, user uuid.UUID, client string, targets []mcpaccess.Target) error {
	return s.createMCPLink(ctx, id, user, client, targets, nil)
}

// CreateMCPApproval stores the selected connections and the code digest in one transaction.
func (s *Store) CreateMCPApproval(ctx context.Context, id, user uuid.UUID, targets []mcpaccess.Target, request mcpaccess.AuthorizationRequest, digest mcpaccess.Digest, expires time.Time) error {
	code := db.InsertMCPAuthorizationCodeParams{
		LinkID: id, CodeHash: digest[:], Resource: request.Resource, RedirectUri: request.RedirectURI,
		Challenge: request.Challenge, ExpiresAt: expires,
	}
	return s.createMCPLink(ctx, id, user, request.ClientID, targets, &code)
}

// createMCPLink writes a link, its scope and an optional authorization code.
func (s *Store) createMCPLink(ctx context.Context, id, user uuid.UUID, client string, targets []mcpaccess.Target, code *db.InsertMCPAuthorizationCodeParams) error {
	if len(targets) == 0 {
		return mcpaccess.ErrUnavailable
	}
	tx, err := s.begin(ctx)
	if err != nil {
		return err
	}
	defer func() { _ = tx.Rollback(ctx) }()
	queries := s.queries.WithTx(tx)
	if err := queries.InsertMCPLink(ctx, db.InsertMCPLinkParams{ID: id, UserID: user, ClientID: client}); err != nil {
		return err
	}
	for _, target := range targets {
		if err := queries.InsertMCPLinkSite(ctx, db.InsertMCPLinkSiteParams{
			LinkID: id, WorkspaceID: target.WorkspaceID, SiteID: target.SiteID,
		}); err != nil {
			return err
		}
	}
	if code != nil {
		if err := queries.InsertMCPAuthorizationCode(ctx, *code); err != nil {
			return err
		}
	}
	return tx.Commit(ctx)
}

// MCPLinkScope returns the approved snapshot only for an active link belonging to the given user and client.
func (s *Store) MCPLinkScope(ctx context.Context, id, user uuid.UUID, client string) (mcpaccess.Scope, error) {
	rows, err := s.queries.ActiveMCPLinkSites(ctx, db.ActiveMCPLinkSitesParams{ID: id, UserID: user, ClientID: client})
	if err != nil {
		return mcpaccess.Scope{}, err
	}
	if len(rows) == 0 {
		return mcpaccess.Scope{}, mcpaccess.ErrUnavailable
	}
	targets := make([]mcpaccess.Target, 0, len(rows))
	for _, row := range rows {
		targets = append(targets, mcpaccess.Target{WorkspaceID: row.WorkspaceID, SiteID: row.SiteID})
	}
	return mcpaccess.NewScope(user, targets), nil
}

// ListMCPLinks returns the owner's active approvals even if their targets were deleted.
func (s *Store) ListMCPLinks(ctx context.Context, user uuid.UUID, client string) ([]mcpaccess.Link, error) {
	rows, err := s.queries.OwnedMCPLinks(ctx, db.OwnedMCPLinksParams{UserID: user, ClientID: client})
	if err != nil {
		return nil, err
	}
	links := make([]mcpaccess.Link, 0, len(rows))
	for _, row := range rows {
		links = append(links, mcpaccess.Link{ID: row.ID, CreatedAt: row.CreatedAt})
	}
	return links, nil
}

// CheckMCPLink verifies current ownership without requiring an existing target.
func (s *Store) CheckMCPLink(ctx context.Context, link, user uuid.UUID, client string) error {
	_, err := s.queries.OwnedMCPLink(ctx, db.OwnedMCPLinkParams{ID: link, UserID: user, ClientID: client})
	if errors.Is(err, pgx.ErrNoRows) {
		return mcpaccess.ErrUnavailable
	}
	return err
}

// RevokeMCPLink disables an active link owned by the given user.
func (s *Store) RevokeMCPLink(ctx context.Context, id, user uuid.UUID) error {
	updated, err := s.queries.RevokeMCPLink(ctx, db.RevokeMCPLinkParams{ID: id, UserID: user})
	if err != nil {
		return err
	}
	if updated == 0 {
		return mcpaccess.ErrUnavailable
	}
	return nil
}

// ExchangeMCPAuthorizationCode consumes a verified code and installs the token digests in one transaction.
// The caller must derive the exchange challenge from a validated PKCE verifier.
func (s *Store) ExchangeMCPAuthorizationCode(ctx context.Context, exchange db.ConsumeMCPAuthorizationCodeParams, accessHash, refreshHash [32]byte) (uuid.UUID, error) {
	tx, err := s.begin(ctx)
	if err != nil {
		return uuid.Nil, err
	}
	defer func() { _ = tx.Rollback(ctx) }()
	queries := s.queries.WithTx(tx)
	link, err := queries.ConsumeMCPAuthorizationCode(ctx, exchange)
	if err != nil {
		return uuid.Nil, err
	}
	written, err := queries.InsertMCPTokenPair(ctx, db.InsertMCPTokenPairParams{
		LinkID: link, Resource: exchange.Resource, IssuedAt: exchange.ExchangedAt,
		AccessHash: accessHash[:], RefreshHash: refreshHash[:],
	})
	if err != nil {
		return uuid.Nil, err
	}
	if written == 0 {
		return uuid.Nil, mcpaccess.ErrUnavailable
	}
	return link, tx.Commit(ctx)
}
