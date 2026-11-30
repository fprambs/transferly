package mcpaccess

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"time"

	"github.com/google/uuid"

	"github.com/fprambs/transferly/internal/core/auth"
	"github.com/fprambs/transferly/internal/core/ports"
)

// Digest represents the stored SHA-256 digest of an opaque credential.
type Digest = [sha256.Size]byte

// Tokens holds freshly issued credentials for a successful OAuth response.
type Tokens struct {
	// Access authenticates requests to the MCP resource.
	Access string
	// Refresh rotates the pair once.
	Refresh string
}

// AccessGrant identifies the user and link associated with a validated token.
type AccessGrant struct {
	// LinkID identifies the approved link whose scope applies.
	LinkID uuid.UUID
	// UserID identifies the owner of the link.
	UserID uuid.UUID
	// ClientID identifies the OAuth client the link belongs to.
	ClientID string
}

// TokenStore persists digests and atomically exchanges or rotates credentials.
type TokenStore interface {
	FindMCPAccess(context.Context, string, Digest, time.Time) (AccessGrant, error)
	SaveMCPCode(context.Context, uuid.UUID, AuthorizationRequest, Digest, time.Time) error
	RedeemMCPCode(context.Context, CodeExchange, string, Digest, Digest, Digest, time.Time) error
	RotateMCPPair(context.Context, OAuthClient, Digest, Digest, Digest, time.Time) error
}

// OAuth issues opaque credentials for the registered MCP client.
type OAuth struct {
	// Client identifies the registered OAuth client and resource.
	Client OAuthClient
	// Store persists the credential digests.
	Store TokenStore
	// Clock supplies grant deadlines and exchange times.
	Clock ports.Clock
}

// VerifyAccess resolves an opaque token for the configured client and resource.
func (o OAuth) VerifyAccess(ctx context.Context, token string) (AccessGrant, error) {
	if token == "" || len(token) > 256 || o.Client.ID == "" || o.Client.Resource == "" {
		return AccessGrant{}, ErrInvalidAuthorization
	}
	grant, err := o.Store.FindMCPAccess(ctx, o.Client.Resource, sha256.Sum256([]byte(token)), o.Clock.Now())
	if err != nil {
		return AccessGrant{}, err
	}
	if grant.ClientID != o.Client.ID {
		return AccessGrant{}, ErrInvalidAuthorization
	}
	return grant, nil
}

// ApprovalStore atomically creates a scoped link and its initial authorization code.
type ApprovalStore interface {
	CreateMCPApproval(context.Context, uuid.UUID, uuid.UUID, []Target, AuthorizationRequest, Digest, time.Time) error
}

// ApproveTargets creates a link and code after checking each selected site's current browse permission.
func (o OAuth) ApproveTargets(ctx context.Context, store ApprovalStore, user uuid.UUID, targets []Target, request AuthorizationRequest, check CheckBrowse) (string, error) {
	if err := o.Client.Validate(request); err != nil {
		return "", err
	}
	if len(targets) == 0 || len(targets) > 1000 {
		return "", ErrUnavailable
	}
	scope := NewScope(user, targets)
	approved := make([]Target, 0, len(scope.targets))
	for target := range scope.targets {
		if err := scope.Authorize(ctx, target, check); err != nil {
			return "", err
		}
		approved = append(approved, target)
	}
	code := rand.Text()
	if err := store.CreateMCPApproval(ctx, uuid.New(), user, approved, request, sha256.Sum256([]byte(code)), o.Clock.Now().Add(5*time.Minute)); err != nil {
		return "", err
	}
	return code, nil
}

// Approve issues a one-time code for a link already approved by its owner.
func (o OAuth) Approve(ctx context.Context, link uuid.UUID, request AuthorizationRequest) (string, error) {
	if err := o.Client.Validate(request); err != nil {
		return "", err
	}
	code := rand.Text()
	if err := o.Store.SaveMCPCode(ctx, link, request, sha256.Sum256([]byte(code)), o.Clock.Now().Add(5*time.Minute)); err != nil {
		return "", err
	}
	return code, nil
}

// Exchange redeems a code by deriving the challenge from the verifier at the server.
func (o OAuth) Exchange(ctx context.Context, code string, exchange CodeExchange) (Tokens, error) {
	challenge, valid := auth.S256Challenge(exchange.Verifier)
	if !valid || code == "" || !o.Client.matchesResource(exchange.ClientID, exchange.Resource) || exchange.RedirectURI != o.Client.Callback() {
		return Tokens{}, ErrInvalidAuthorization
	}
	tokens, access, refresh := newPair()
	if err := o.Store.RedeemMCPCode(ctx, exchange, challenge, sha256.Sum256([]byte(code)), access, refresh, o.Clock.Now()); err != nil {
		return Tokens{}, err
	}
	return tokens, nil
}

// Refresh rotates a pair without extending its persisted deadline or unlocking the vault.
func (o OAuth) Refresh(ctx context.Context, clientID, resource, previous string) (Tokens, error) {
	if previous == "" || !o.Client.matchesResource(clientID, resource) {
		return Tokens{}, ErrInvalidAuthorization
	}
	tokens, access, refresh := newPair()
	if err := o.Store.RotateMCPPair(ctx, o.Client, sha256.Sum256([]byte(previous)), access, refresh, o.Clock.Now()); err != nil {
		return Tokens{}, err
	}
	return tokens, nil
}

// matchesResource checks the configured client and exact resource.
func (c OAuthClient) matchesResource(client, resource string) bool {
	return c.ID != "" && c.Resource != "" && c.ID == client && c.Resource == resource
}

// newPair generates independent credentials and their storage digests.
func newPair() (Tokens, Digest, Digest) {
	tokens := Tokens{Access: rand.Text(), Refresh: rand.Text()}
	return tokens, sha256.Sum256([]byte(tokens.Access)), sha256.Sum256([]byte(tokens.Refresh))
}
