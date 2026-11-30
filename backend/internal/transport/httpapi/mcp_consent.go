package httpapi

import (
	"context"
	"errors"
	"html/template"
	"net/http"
	"net/url"
	"strings"

	"github.com/google/uuid"

	"github.com/fprambs/transferly/internal/core/auth"
	"github.com/fprambs/transferly/internal/core/mcpaccess"
	"github.com/fprambs/transferly/internal/core/workspace"
)

// mcpConsentGroup contains only connection names and form identifiers for one workspace.
type mcpConsentGroup struct {
	Name  string
	Sites []mcpConsentSite
}

// mcpConsentSite is a checkbox for a single eligible connection.
type mcpConsentSite struct {
	Name, Value string
}

// mcpConsentDocument shows an explicit selection with nothing preapproved.
var mcpConsentDocument = template.Must(template.New("mcp-consent").Parse(`<!doctype html>
<html lang="{{if .Spanish}}es{{else}}en{{end}}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Claude · Transferly</title>
<main>
<h1>{{if .Spanish}}Vincular Claude{{else}}Link Claude{{end}}</h1>
<p>{{if .Spanish}}Selecciona las conexiones cuyos nombres y metadatos de archivos podrá consultar Claude.{{else}}Select the connections whose names and file metadata Claude may browse.{{end}}</p>
{{if .Groups}}
<form method="post">
<input type="hidden" name="csrf" value="{{.CSRF}}">
{{range .Groups}}<fieldset><legend><bdi>{{.Name}}</bdi></legend>
{{range .Sites}}<div><label><input type="checkbox" name="target" value="{{.Value}}"> <bdi>{{.Name}}</bdi></label></div>{{end}}
</fieldset>{{end}}
<button type="submit">{{if .Spanish}}Aprobar selección{{else}}Approve selection{{end}}</button>
</form>
{{else}}<p>{{if .Spanish}}No hay conexiones disponibles.{{else}}No connections are available.{{end}}</p>{{end}}
<p><a href="/">{{if .Spanish}}Cancelar{{else}}Cancel{{end}}</a></p>
</main>
</html>`))

// mcpConsentPage validates the request and lists connections the signed-in browser user may browse.
func mcpConsentPage(d Deps) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Referrer-Policy", "no-referrer")
		if _, err := parseMCPAuthorizeQuery(d.MCPOAuth.Client, r.URL.RawQuery); err != nil {
			writeMCPTokenError(w, http.StatusBadRequest, "invalid_request")
			return
		}
		principal, ok := principalFrom(r.Context())
		if !ok {
			next := mcpAuthorizePath + "?" + r.URL.RawQuery
			w.Header().Set("Location", "/login?"+url.Values{"redirect": {next}}.Encode())
			w.WriteHeader(http.StatusSeeOther)
			return
		}
		if principal.bearer || principal.Session.Kind == auth.SessionCLI {
			writeProblem(w, http.StatusForbidden, "browser_session_required", nil)
			return
		}
		groups, err := mcpConsentGroups(r.Context(), d, principal.User.ID)
		if err != nil {
			writeMCPTokenError(w, http.StatusInternalServerError, "server_error")
			return
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Content-Security-Policy", strings.Replace(contentSecurityPolicy, "form-action 'self'", "form-action 'self' "+d.MCPOAuth.Client.Callback(), 1))
		_ = mcpConsentDocument.Execute(w, struct {
			Groups  []mcpConsentGroup
			CSRF    string
			Spanish bool
		}{groups, auth.CSRFToken(d.InstanceKey, principal.Session.ID), strings.HasPrefix(strings.ToLower(r.Header.Get("Accept-Language")), "es")})
	}
}

// mcpConsentGroups lists only browseable saved connections and exposes no connection configuration.
func mcpConsentGroups(ctx context.Context, d Deps, user uuid.UUID) ([]mcpConsentGroup, error) {
	workspaces, err := d.Workspaces.List(ctx, user)
	if err != nil {
		return nil, err
	}
	var groups []mcpConsentGroup
	for _, space := range workspaces {
		sites, err := d.Sites.List(ctx, user, space.ID)
		if errors.Is(err, workspace.ErrForbidden) || errors.Is(err, workspace.ErrNotFound) {
			continue
		}
		if err != nil {
			return nil, err
		}
		group := mcpConsentGroup{Name: space.Name}
		for _, site := range sites {
			group.Sites = append(group.Sites, mcpConsentSite{site.Name, space.ID.String() + "/" + site.ID.String()})
		}
		if len(group.Sites) > 0 {
			groups = append(groups, group)
		}
	}
	return groups, nil
}

// mcpConsentSubmit approves a selection only from a CSRF-verified browser session.
func mcpConsentSubmit(d Deps) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Referrer-Policy", "no-referrer")
		principal, ok := principalFrom(r.Context())
		if !ok {
			writeProblem(w, http.StatusUnauthorized, "unauthenticated", nil)
			return
		}
		if principal.bearer || principal.Session.Kind == auth.SessionCLI {
			writeProblem(w, http.StatusForbidden, "browser_session_required", nil)
			return
		}
		request, err := parseMCPAuthorizeQuery(d.MCPOAuth.Client, r.URL.RawQuery)
		if err != nil || r.ParseForm() != nil {
			writeMCPTokenError(w, http.StatusBadRequest, "invalid_request")
			return
		}
		if len(r.PostForm["csrf"]) != 1 || !auth.VerifyCSRF(d.InstanceKey, principal.Session.ID, r.PostForm.Get("csrf")) {
			writeProblem(w, http.StatusForbidden, "csrf_invalid", nil)
			return
		}
		if ok, _ := d.Limits.MCPToken.Allow("mcp-consent:user:" + principal.User.ID.String()); !ok {
			writeMCPTokenError(w, http.StatusTooManyRequests, "temporarily_unavailable")
			return
		}
		targets, valid := mcpConsentTargets(r.PostForm["target"])
		if !valid {
			writeMCPTokenError(w, http.StatusBadRequest, "invalid_request")
			return
		}
		code, err := d.MCPOAuth.ApproveTargets(r.Context(), d.MCPApprovals, principal.User.ID, targets, request,
			func(ctx context.Context, user uuid.UUID, target mcpaccess.Target, _ workspace.Action) error {
				_, err := d.Sites.Get(ctx, user, target.WorkspaceID, target.SiteID)
				return err
			})
		if errors.Is(err, mcpaccess.ErrUnavailable) {
			writeMCPTokenError(w, http.StatusForbidden, "access_denied")
			return
		}
		if err != nil {
			writeMCPTokenError(w, http.StatusInternalServerError, "server_error")
			return
		}
		result := url.Values{"code": {code}, "state": {request.State}, "iss": {strings.TrimSuffix(d.MCPOAuth.Client.Resource, mcpResourcePath)}}
		w.Header().Set("Location", d.MCPOAuth.Client.Callback()+"?"+result.Encode())
		w.WriteHeader(http.StatusSeeOther)
	}
}

// mcpConsentTargets decodes explicit workspace and site pairs from the submitted selection.
func mcpConsentTargets(values []string) ([]mcpaccess.Target, bool) {
	if len(values) == 0 || len(values) > 1000 {
		return nil, false
	}
	targets := make([]mcpaccess.Target, 0, len(values))
	for _, value := range values {
		space, site, _ := strings.Cut(value, "/")
		workspaceID, workspaceErr := uuid.Parse(space)
		siteID, siteErr := uuid.Parse(site)
		if workspaceErr != nil || siteErr != nil {
			return nil, false
		}
		targets = append(targets, mcpaccess.Target{WorkspaceID: workspaceID, SiteID: siteID})
	}
	return targets, true
}
