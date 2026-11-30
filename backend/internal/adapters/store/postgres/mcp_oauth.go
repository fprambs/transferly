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

var _ mcpaccess.TokenStore = (*Store)(nil)

// FindMCPAccess implements [mcpaccess.TokenStore].
func (s *Store) FindMCPAccess(ctx context.Context, resource string, hash mcpaccess.Digest, now time.Time) (mcpaccess.AccessGrant, error) {
	row, err := s.queries.ActiveMCPAccessToken(ctx, db.ActiveMCPAccessTokenParams{
		AccessHash: hash[:], Resource: resource, CheckedAt: now,
	})
	if err != nil {
		return mcpaccess.AccessGrant{}, mcpGrantError(err)
	}
	return mcpaccess.AccessGrant{LinkID: row.LinkID, UserID: row.UserID, ClientID: row.ClientID}, nil
}

// SaveMCPCode implements [mcpaccess.TokenStore].
func (s *Store) SaveMCPCode(ctx context.Context, link uuid.UUID, request mcpaccess.AuthorizationRequest, hash mcpaccess.Digest, expires time.Time) error {
	return s.queries.InsertMCPAuthorizationCode(ctx, db.InsertMCPAuthorizationCodeParams{
		LinkID: link, CodeHash: hash[:], Resource: request.Resource,
		RedirectUri: request.RedirectURI, Challenge: request.Challenge, ExpiresAt: expires,
	})
}

// RedeemMCPCode implements [mcpaccess.TokenStore].
func (s *Store) RedeemMCPCode(ctx context.Context, exchange mcpaccess.CodeExchange, challenge string, code, access, refresh mcpaccess.Digest, now time.Time) error {
	_, err := s.ExchangeMCPAuthorizationCode(ctx, db.ConsumeMCPAuthorizationCodeParams{
		CodeHash: code[:], ClientID: exchange.ClientID, Resource: exchange.Resource,
		RedirectUri: exchange.RedirectURI, Challenge: challenge, ExchangedAt: now,
	}, access, refresh)
	return mcpGrantError(err)
}

// RotateMCPPair implements [mcpaccess.TokenStore].
func (s *Store) RotateMCPPair(ctx context.Context, client mcpaccess.OAuthClient, previous, access, refresh mcpaccess.Digest, now time.Time) error {
	_, err := s.queries.RotateMCPTokenPair(ctx, db.RotateMCPTokenPairParams{
		ClientID: client.ID, Resource: client.Resource, IssuedAt: now,
		PreviousHash: previous[:], AccessHash: access[:], RefreshHash: refresh[:],
	})
	return mcpGrantError(err)
}

// mcpGrantError maps unavailable authorizations to a single error.
func mcpGrantError(err error) error {
	if errors.Is(err, pgx.ErrNoRows) || errors.Is(err, mcpaccess.ErrUnavailable) {
		return mcpaccess.ErrInvalidAuthorization
	}
	return err
}
