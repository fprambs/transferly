-- name: InsertMCPTokenPair :execrows
INSERT INTO mcp_tokens (access_hash, refresh_hash, link_id, resource, access_expires_at, refresh_expires_at)
SELECT sqlc.arg(access_hash), sqlc.arg(refresh_hash), id, sqlc.arg(resource),
    LEAST(sqlc.arg(issued_at)::timestamptz + interval '10 minutes', created_at + interval '720 hours'),
    created_at + interval '720 hours'
FROM mcp_links
WHERE id = sqlc.arg(link_id) AND revoked_at IS NULL
    AND created_at + interval '720 hours' > sqlc.arg(issued_at)::timestamptz;

-- name: RotateMCPTokenPair :one
WITH active_link AS (
    SELECT l.id
    FROM mcp_links AS l
    JOIN mcp_tokens AS t ON t.link_id = l.id
    WHERE t.refresh_hash = sqlc.arg(previous_hash)
        AND l.client_id = sqlc.arg(client_id) AND l.revoked_at IS NULL
    FOR UPDATE OF l
)
UPDATE mcp_tokens AS t
SET access_hash = sqlc.arg(access_hash), refresh_hash = sqlc.arg(refresh_hash),
    access_expires_at = LEAST(sqlc.arg(issued_at)::timestamptz + interval '10 minutes', t.refresh_expires_at)
FROM active_link AS l
WHERE t.link_id = l.id AND t.refresh_hash = sqlc.arg(previous_hash)
    AND t.resource = sqlc.arg(resource) AND t.refresh_expires_at > sqlc.arg(issued_at)::timestamptz
RETURNING t.link_id;

-- name: ActiveMCPAccessToken :one
SELECT l.id AS link_id, l.user_id, l.client_id, t.access_expires_at
FROM mcp_tokens AS t JOIN mcp_links AS l ON l.id = t.link_id
WHERE t.access_hash = sqlc.arg(access_hash) AND t.resource = sqlc.arg(resource)
    AND t.access_expires_at > sqlc.arg(checked_at) AND l.revoked_at IS NULL;

-- name: DeleteExpiredMCPTokens :execrows
DELETE FROM mcp_tokens WHERE refresh_expires_at <= $1;
