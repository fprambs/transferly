package httpapi

import (
	"html/template"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/fprambs/transferly/internal/core/auth"
)

// mcpLinksPath is the signed-in user's list of saved Claude links.
const mcpLinksPath = "/oauth/mcp/links"

// mcpLinksDocument shows active approvals and their current unlock state.
var mcpLinksDocument = template.Must(template.New("mcp-links").Parse(`<!doctype html>
<html lang="{{if .Spanish}}es{{else}}en{{end}}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Claude · Transferly</title>
<main>
<h1>{{if .Spanish}}Vínculos de Claude{{else}}Claude links{{end}}</h1>
{{if .Links}}<ul>
{{range .Links}}<li><a href="{{.URL}}">{{if $.Spanish}}Gestionar vínculo{{else}}Manage link{{end}}</a>
(<time datetime="{{.Timestamp}}">{{.Date}}</time> UTC) ·
{{if .Unlocked}}{{if $.Spanish}}Desbloqueado{{else}}Unlocked{{end}}{{else}}{{if $.Spanish}}Bloqueado{{else}}Locked{{end}}{{end}}</li>{{end}}
</ul>{{else}}<p>{{if .Spanish}}No tienes vínculos activos.{{else}}You have no active links.{{end}}</p>{{end}}
<p><a href="/">{{if .Spanish}}Volver a Transferly{{else}}Back to Transferly{{end}}</a></p>
</main>
</html>`))

// mcpLinksBrowser lists only approvals owned by the authenticated browser user.
func mcpLinksBrowser(d Deps) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Referrer-Policy", "no-referrer")
		principal, ok := principalFrom(r.Context())
		if !ok {
			w.Header().Set("Location", "/login?"+url.Values{"redirect": {mcpLinksPath}}.Encode())
			w.WriteHeader(http.StatusSeeOther)
			return
		}
		if principal.bearer || principal.Session.Kind == auth.SessionCLI {
			writeProblem(w, http.StatusForbidden, "browser_session_required", nil)
			return
		}
		links, err := d.MCPScopes.ListMCPLinks(r.Context(), principal.User.ID, d.MCPOAuth.Client.ID)
		if err != nil {
			writeProblem(w, http.StatusInternalServerError, "internal_error", nil)
			return
		}
		type item struct {
			URL, Timestamp, Date string
			Unlocked             bool
		}
		items := make([]item, 0, len(links))
		for _, link := range links {
			created := link.CreatedAt.UTC()
			items = append(items, item{
				URL:       mcpUnlockPath + "?link=" + link.ID.String(),
				Timestamp: created.Format(time.RFC3339), Date: created.Format("2006-01-02 15:04:05"),
				Unlocked: d.MCPVault.Windows.Current(link.ID) != nil,
			})
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_ = mcpLinksDocument.Execute(w, struct {
			Links   []item
			Spanish bool
		}{items, strings.HasPrefix(strings.ToLower(r.Header.Get("Accept-Language")), "es")})
	}
}
