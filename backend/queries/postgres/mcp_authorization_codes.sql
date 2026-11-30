-- name: InsertMCPAuthorizationCode :exec
INSERT INTO mcp_authorization_codes (code_hash, link_id, resource, redirect_uri, challenge, expires_at)
VALUES ($1, $2, $3, $4, $5, $6);

-- name: ConsumeMCPAuthorizationCode :one
WITH active_link AS (
    SELECT ml.id
    FROM mcp_links AS ml
    JOIN mcp_authorization_codes AS ac ON ac.link_id = ml.id
    WHERE ac.code_hash = sqlc.arg(code_hash)
        AND ml.client_id = sqlc.arg(client_id)
        AND ml.revoked_at IS NULL
    FOR UPDATE OF ml
)
DELETE FROM mcp_authorization_codes AS ac
USING active_link AS link
WHERE ac.link_id = link.id AND ac.code_hash = sqlc.arg(code_hash)
    AND ac.resource = sqlc.arg(resource)
    AND ac.redirect_uri = sqlc.arg(redirect_uri)
    AND ac.challenge = sqlc.arg(challenge)
    AND ac.expires_at > sqlc.arg(exchanged_at)
RETURNING ac.link_id;

-- name: DeleteExpiredMCPAuthorizationCodes :execrows
DELETE FROM mcp_authorization_codes WHERE expires_at <= $1;
