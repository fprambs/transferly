package httpapi

import (
	"errors"
	"html/template"
	"net/http"
	"net/url"
	"strings"

	"github.com/google/uuid"

	"github.com/fprambs/transferly/internal/core/auth"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
)

// mcpUnlockPath lets the owner unlock one approved link independently of the browser vault.
const mcpUnlockPath = "/oauth/mcp/unlock"

// mcpUnlockDocument renders the local password form and success state.
var mcpUnlockDocument = template.Must(template.New("mcp-unlock").Parse(`<!doctype html>
<html lang="{{if .Spanish}}es{{else}}en{{end}}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Claude · Transferly</title>
<main>
<p><a href="/oauth/mcp/links">{{if .Spanish}}Vínculos de Claude{{else}}Claude links{{end}}</a></p>
<h1>{{if .Spanish}}Acceso de Claude{{else}}Claude access{{end}}</h1>
{{if .Unlocked}}
<p>{{if .Spanish}}Acceso desbloqueado. Puedes volver a Claude.{{else}}Access unlocked. You can return to Claude.{{end}}</p>
<form method="post">
<input type="hidden" name="csrf" value="{{.CSRF}}">
<button type="submit" name="action" value="lock">{{if .Spanish}}Bloquear acceso{{else}}Lock access{{end}}</button>
</form>
{{else}}
<p>{{if .Spanish}}El acceso vence tras dos horas de inactividad o al cabo de ocho horas.{{else}}Access expires after two hours of inactivity or eight hours total.{{end}}</p>
<form method="post">
<input type="hidden" name="csrf" value="{{.CSRF}}">
<label>{{if .Spanish}}Contraseña de la bóveda{{else}}Vault password{{end}}
<input type="password" name="password" autocomplete="current-password" required></label>
<button type="submit" name="action" value="unlock">{{if .Spanish}}Desbloquear{{else}}Unlock{{end}}</button>
</form>
{{end}}
<form method="post">
<input type="hidden" name="csrf" value="{{.CSRF}}">
<p>{{if .Spanish}}Revocar invalida el vínculo. Para recuperar el acceso, vuelve a vincular Claude.{{else}}Revoking invalidates the link. To restore access, link Claude again.{{end}}</p>
<button type="submit" name="action" value="revoke">{{if .Spanish}}Revocar vínculo{{else}}Revoke link{{end}}</button>
</form>
</main>
</html>`))

// mcpUnlockBrowser verifies ownership and manages a link and its short-lived vault window from the web session.
func mcpUnlockBrowser(d Deps) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Referrer-Policy", "no-referrer")
		link, err := uuid.Parse(r.URL.Query().Get("link"))
		if err != nil || link == uuid.Nil {
			writeProblem(w, http.StatusNotFound, "not_found", nil)
			return
		}
		principal, ok := principalFrom(r.Context())
		if !ok && r.Method == http.MethodGet {
			next := mcpUnlockPath + "?link=" + link.String()
			w.Header().Set("Location", "/login?"+url.Values{"redirect": {next}}.Encode())
			w.WriteHeader(http.StatusSeeOther)
			return
		}
		if !ok {
			writeProblem(w, http.StatusUnauthorized, "unauthenticated", nil)
			return
		}
		if principal.bearer || principal.Session.Kind == auth.SessionCLI {
			writeProblem(w, http.StatusForbidden, "browser_session_required", nil)
			return
		}
		ctx := r.Context()
		client := d.MCPOAuth.Client.ID
		if err := d.MCPScopes.CheckMCPLink(ctx, link, principal.User.ID, client); err != nil {
			writeProblem(w, http.StatusNotFound, "not_found", nil)
			return
		}
		if r.Method == http.MethodPost {
			if r.ParseForm() != nil || len(r.PostForm["csrf"]) != 1 || !auth.VerifyCSRF(d.InstanceKey, principal.Session.ID, r.PostForm.Get("csrf")) {
				writeProblem(w, http.StatusForbidden, "csrf_invalid", nil)
				return
			}
			if len(r.PostForm["action"]) != 1 {
				writeProblem(w, http.StatusBadRequest, "invalid_request", nil)
				return
			}
			switch r.PostForm.Get("action") {
			case "unlock":
				if !enableMCPWindow(w, r, d, link, principal) {
					return
				}
			case "lock":
				d.MCPVault.Windows.Lock(link)
			case "revoke":
				err := d.MCPScopes.RevokeMCPLink(ctx, link, principal.User.ID)
				if errors.Is(err, mcpaccess.ErrUnavailable) {
					writeProblem(w, http.StatusNotFound, "not_found", nil)
					return
				}
				if err != nil {
					writeProblem(w, http.StatusInternalServerError, "internal_error", nil)
					return
				}
				d.MCPVault.Windows.Lock(link)
				w.Header().Set("Location", mcpLinksPath)
				w.WriteHeader(http.StatusSeeOther)
				return
			default:
				writeProblem(w, http.StatusBadRequest, "invalid_request", nil)
				return
			}
		}
		unlocked := d.MCPVault.Windows.Current(link) != nil
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_ = mcpUnlockDocument.Execute(w, struct {
			CSRF              string
			Spanish, Unlocked bool
		}{auth.CSRFToken(d.InstanceKey, principal.Session.ID), strings.HasPrefix(strings.ToLower(r.Header.Get("Accept-Language")), "es"), unlocked})
	}
}

// enableMCPWindow checks the vault password and confirms the grant still exists before reporting success.
func enableMCPWindow(w http.ResponseWriter, r *http.Request, d Deps, link uuid.UUID, principal authenticated) bool {
	if ok, _ := d.Limits.MCPToken.Allow("mcp-unlock:user:" + principal.User.ID.String()); !ok {
		writeProblem(w, http.StatusTooManyRequests, "too_many_attempts", nil)
		return false
	}
	ctx := r.Context()
	if _, err := d.MCPVault.Enable(ctx, d.MCPLifetime, link, principal.User.ID, r.PostForm.Get("password")); err != nil {
		writeProblem(w, http.StatusForbidden, "invalid_password", nil)
		return false
	}
	if _, err := d.MCPScopes.MCPLinkScope(ctx, link, principal.User.ID, d.MCPOAuth.Client.ID); err != nil {
		d.MCPVault.Windows.Lock(link)
		writeProblem(w, http.StatusNotFound, "not_found", nil)
		return false
	}
	return true
}
