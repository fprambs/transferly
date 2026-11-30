package httpapi

import (
	"html/template"
	"net/http"
	"net/url"
	"strings"

	"github.com/google/uuid"

	"github.com/fprambs/transferly/internal/core/auth"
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
<h1>{{if .Spanish}}Desbloquear el acceso de Claude{{else}}Unlock Claude access{{end}}</h1>
{{if .Unlocked}}
<p>{{if .Spanish}}Acceso desbloqueado. Puedes volver a Claude.{{else}}Access unlocked. You can return to Claude.{{end}}</p>
{{else}}
<p>{{if .Spanish}}El acceso vence tras dos horas de inactividad o al cabo de ocho horas.{{else}}Access expires after two hours of inactivity or eight hours total.{{end}}</p>
<form method="post">
<input type="hidden" name="csrf" value="{{.CSRF}}">
<label>{{if .Spanish}}Contraseña de la bóveda{{else}}Vault password{{end}}
<input type="password" name="password" autocomplete="current-password" required></label>
<button type="submit">{{if .Spanish}}Desbloquear{{else}}Unlock{{end}}</button>
</form>
{{end}}
</main>
</html>`))

// mcpUnlockBrowser verifies ownership and enables a short-lived vault window from the web session.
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
		if _, err := d.MCPScopes.MCPLinkScope(ctx, link, principal.User.ID, client); err != nil {
			writeProblem(w, http.StatusNotFound, "not_found", nil)
			return
		}
		unlocked := r.Method == http.MethodPost
		if unlocked {
			if r.ParseForm() != nil || len(r.PostForm["csrf"]) != 1 || !auth.VerifyCSRF(d.InstanceKey, principal.Session.ID, r.PostForm.Get("csrf")) {
				writeProblem(w, http.StatusForbidden, "csrf_invalid", nil)
				return
			}
			if ok, _ := d.Limits.MCPToken.Allow("mcp-unlock:user:" + principal.User.ID.String()); !ok {
				writeProblem(w, http.StatusTooManyRequests, "too_many_attempts", nil)
				return
			}
			if _, err := d.MCPVault.Enable(ctx, d.MCPLifetime, link, principal.User.ID, r.PostForm.Get("password")); err != nil {
				writeProblem(w, http.StatusForbidden, "invalid_password", nil)
				return
			}
			if _, err := d.MCPScopes.MCPLinkScope(ctx, link, principal.User.ID, client); err != nil {
				d.MCPVault.Windows.Lock(link)
				writeProblem(w, http.StatusNotFound, "not_found", nil)
				return
			}
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_ = mcpUnlockDocument.Execute(w, struct {
			CSRF              string
			Spanish, Unlocked bool
		}{auth.CSRFToken(d.InstanceKey, principal.Session.ID), strings.HasPrefix(strings.ToLower(r.Header.Get("Accept-Language")), "es"), unlocked})
	}
}
