//! Finds or creates the server-side connection for the quick connection form.

use std::collections::HashMap;

use transferly_client::models::{Collection, Connector, QuickConnectInput, Site, SiteInput};

use super::super::home::quick::{Address, Connected, Request};
use super::{Api, CallError, failure};

/// The top-level collection for connections saved from the quick connection form.
const COLLECTION: &str = "Quick connections";

/// Reuses a saved site across collections or creates the requested connection.
pub(super) async fn connect(
    api: &Api,
    workspace: &str,
    request: &Request,
) -> Result<Box<Connected>, CallError> {
    let (catalog, sites) =
        tokio::try_join!(api.connectors(), api.sites(workspace)).map_err(failure)?;
    let input = site_input(request, &catalog)?;
    if let Some(site) = sites.into_iter().find(|site| matches_site(site, &input)) {
        return Ok(Box::new(Connected {
            site,
            collection: None,
            temporary: false,
        }));
    }
    if request.save {
        return save(api, workspace, input).await.map(Box::new);
    }
    if request.password.is_empty() {
        return Err(refused("quick_password_required"));
    }
    let body = QuickConnectInput {
        connector: input.connector,
        config: input.config,
        secrets: input.secrets,
    };
    let quick = api
        .create_quick_connection(workspace, &body)
        .await
        .map_err(failure)?;
    Ok(Box::new(Connected {
        site: Site {
            id: quick.id,
            name: input.name,
            connector: quick.connector,
            config: quick.config,
            ..Site::default()
        },
        collection: None,
        temporary: true,
    }))
}

/// Creates a site in the quick connection collection.
async fn save(api: &Api, workspace: &str, mut input: SiteInput) -> Result<Connected, CallError> {
    let collection = match lookup_collection(api, workspace).await? {
        Some(collection) => collection,
        None => match api.create_collection(workspace, COLLECTION).await {
            Ok(collection) => collection,
            Err(error) if error.code() == Some("collection_name_taken") => {
                lookup_collection(api, workspace)
                    .await?
                    .ok_or(failure(error))?
            }
            Err(error) => return Err(failure(error)),
        },
    };
    input.collection_id = Some(collection.id);
    let site = api.create_site(workspace, &input).await.map_err(failure)?;
    Ok(Connected {
        site,
        collection: Some(collection),
        temporary: false,
    })
}

/// Finds the top-level collection regardless of capitalization.
async fn lookup_collection(api: &Api, workspace: &str) -> Result<Option<Collection>, CallError> {
    let collections = api.collections(workspace).await.map_err(failure)?;
    Ok(collections.into_iter().find(|collection| {
        collection.parent_id.is_none() && collection.name.eq_ignore_ascii_case(COLLECTION)
    }))
}

/// Builds a site with the settings accepted by the selected connector.
fn site_input(request: &Request, catalog: &[Connector]) -> Result<SiteInput, CallError> {
    let address = &request.address;
    let connector = catalog
        .iter()
        .find(|connector| connector.enabled && connector.r#type == address.scheme)
        .or_else(|| {
            catalog.iter().find(|connector| {
                address.scheme == "ftps" && connector.enabled && connector.r#type == "ftp"
            })
        })
        .ok_or_else(|| refused("connector_disabled"))?;
    if address.user.is_empty() {
        return Err(refused("quick_username_required"));
    }
    let mut config = HashMap::from([
        ("host".to_owned(), address.host.clone()),
        ("port".to_owned(), port(address, connector)),
        ("username".to_owned(), address.user.clone()),
        (
            "auth".to_owned(),
            if request.password.is_empty() {
                "ask"
            } else {
                "password"
            }
            .to_owned(),
        ),
    ]);
    if address.scheme == "ftps" && connector.r#type == "ftp" {
        config.insert("encryption".to_owned(), "implicit".to_owned());
    }
    let mut input = SiteInput::new(
        format!("{}@{}", address.user, address.host),
        connector.r#type.clone(),
        config,
    );
    input.secrets = (!request.password.is_empty())
        .then(|| HashMap::from([("password".to_owned(), request.password.clone())]));
    Ok(input)
}

/// Resolves the explicit port or the matching catalog default.
fn port(address: &Address, connector: &Connector) -> String {
    if let Some(port) = address.port {
        return port.to_string();
    }
    connector
        .fields
        .iter()
        .find(|field| field.name == "port")
        .and_then(|field| {
            let implicit = address.scheme == "ftps" && connector.r#type == "ftp";
            let conditional = field.defaults.iter().flatten().find(|default| {
                implicit
                    && default.when.field == "encryption"
                    && default
                        .when
                        .r#in
                        .iter()
                        .flatten()
                        .any(|value| value == "implicit")
            });
            conditional
                .map(|default| &default.value)
                .or(field.default.as_ref())
        })
        .cloned()
        .unwrap_or_default()
}

/// Compares only the address fields that identify a connection.
fn matches_site(site: &Site, input: &SiteInput) -> bool {
    site.connector == input.connector
        && site
            .config
            .get("host")
            .zip(input.config.get("host"))
            .is_some_and(|(site, input)| {
                site.eq_ignore_ascii_case(input)
                    || site
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|site| input.parse::<std::net::IpAddr>().ok() == Some(site))
            })
        && site.config.get("port") == input.config.get("port")
        && site.config.get("username") == input.config.get("username")
}

/// A local refusal presented through the same translation path as server errors.
fn refused(code: &str) -> CallError {
    CallError {
        code: Some(code.to_owned()),
        ..CallError::default()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use serde_json::json;
    use transferly_client::models::{ConnectorCondition, ConnectorDefault, ConnectorField};
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::ui::home::{Call, Reply, Session};

    /// A request for an SFTP address without an explicit port.
    fn request() -> Request {
        Request {
            address: Address {
                scheme: "sftp".to_owned(),
                host: "example.net".to_owned(),
                port: None,
                user: "ana".to_owned(),
                path: "/dir".to_owned(),
            },
            password: String::new(),
            save: true,
        }
    }

    /// A connector schema with an ordinary and an implicit TLS port.
    fn connector(kind: &str, port: &str) -> Connector {
        Connector {
            r#type: kind.to_owned(),
            enabled: true,
            fields: vec![ConnectorField {
                name: "port".to_owned(),
                default: Some(port.to_owned()),
                defaults: Some(vec![ConnectorDefault {
                    when: ConnectorCondition {
                        field: "encryption".to_owned(),
                        r#in: Some(vec!["implicit".to_owned()]),
                    },
                    value: "990".to_owned(),
                }]),
                ..ConnectorField::default()
            }],
            ..Connector::default()
        }
    }

    /// Defaults come from the catalog, including the FTP connector's implicit TLS setting.
    #[test]
    fn prepares_connector_settings() {
        let mut request = request();
        let catalog = [connector("sftp", "22"), connector("ftp", "21")];
        let input = site_input(&request, &catalog).expect("SFTP settings");
        assert_eq!(input.config["port"], "22");
        assert_eq!(input.config["auth"], "ask");
        assert_eq!(input.secrets, None);

        request.address.scheme = "ftps".to_owned();
        request.password = "pw".to_owned();
        let input = site_input(&request, &catalog).expect("FTPS alias");
        assert_eq!(input.connector, "ftp");
        assert_eq!(input.config["port"], "990");
        assert_eq!(input.config["encryption"], "implicit");
        assert_eq!(input.secrets.expect("secret")["password"], "pw");

        let catalog = [connector("ftps", "1990")];
        let input = site_input(&request, &catalog).expect("dedicated FTPS");
        assert_eq!(input.connector, "ftps");
        assert_eq!(input.config["port"], "1990");
        request.address.port = Some(1021);
        let input = site_input(&request, &catalog).expect("explicit port");
        assert_eq!(input.config["port"], "1021");
        assert_eq!(
            site_input(&request, &[]),
            Err(refused("connector_disabled"))
        );
        request.address.user.clear();
        assert_eq!(
            site_input(&request, &catalog),
            Err(refused("quick_username_required"))
        );
    }

    /// A quick connection matches a saved site by address, including equivalent IPv6 spellings.
    #[test]
    fn identifies_saved_sites() {
        let mut request = request();
        request.address.host = "2001:db8::1".to_owned();
        let input = site_input(&request, &[connector("sftp", "22")]).expect("settings");
        let mut site = Site {
            connector: input.connector.clone(),
            config: input.config.clone(),
            ..Site::default()
        };
        site.config
            .insert("host".to_owned(), "2001:0db8::1".to_owned());
        assert!(matches_site(&site, &input));
        site.config.insert("port".to_owned(), "2222".to_owned());
        assert!(!matches_site(&site, &input));
        site.config.insert("port".to_owned(), "22".to_owned());
        site.config
            .insert("username".to_owned(), "other".to_owned());
        assert!(!matches_site(&site, &input));
        site.config
            .insert("host".to_owned(), "elsewhere".to_owned());
        assert!(!matches_site(&site, &input));
        site.config.remove("host");
        assert!(!matches_site(&site, &input));
        site.connector = "ftp".to_owned();
        assert!(!matches_site(&site, &input));
    }

    /// The test server's workspace endpoint.
    fn workspace_path() -> String {
        format!("/api/v1/workspaces/{}", uuid::Uuid::from_u128(1))
    }

    /// Mounts catalog and site list responses for a quick connection submission.
    async fn catalog_and_sites(server: &MockServer, sites: &[Site], calls: u64) {
        for (endpoint, body) in [
            (
                "/api/v1/connectors".to_owned(),
                json!([connector("sftp", "22")]),
            ),
            (format!("{}/sites", workspace_path()), json!(sites)),
        ] {
            Mock::given(method("GET"))
                .and(path(endpoint))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(calls)
                .mount(server)
                .await;
        }
    }

    /// Runs the real runtime call against the given mock server.
    async fn perform(server: &MockServer, call: Call) -> Reply {
        let session = Session {
            server: url::Url::parse(&server.uri()).expect("server URL"),
            token: "test-token".to_owned(),
        };
        super::super::perform(&session, call, None).await
    }

    /// Saved submissions create the collection and site, and later reuse the site in any collection.
    #[tokio::test]
    async fn saves_or_reuses_a_site() {
        let server = MockServer::start().await;
        catalog_and_sites(&server, &[], 1).await;
        let base = workspace_path();
        let workspace = uuid::Uuid::from_u128(1);
        let collection = Collection {
            id: uuid::Uuid::from_u128(2),
            name: COLLECTION.to_owned(),
            parent_id: None,
        };
        let mut request = request();
        request.password = "pw".to_owned();
        let mut input = site_input(&request, &[connector("sftp", "22")]).expect("settings");
        input.collection_id = Some(collection.id);
        let site = Site {
            id: uuid::Uuid::from_u128(3),
            name: input.name.clone(),
            connector: input.connector.clone(),
            config: input.config.clone(),
            collection_id: input.collection_id,
            secrets: vec!["password".to_owned()],
            ..Site::default()
        };
        Mock::given(method("GET"))
            .and(path(format!("{base}/collections")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{base}/collections")))
            .and(body_json(json!({"name": COLLECTION})))
            .respond_with(ResponseTemplate::new(201).set_body_json(&collection))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{base}/sites")))
            .and(body_json(json!(input)))
            .respond_with(ResponseTemplate::new(201).set_body_json(&site))
            .expect(1)
            .mount(&server)
            .await;
        let call = Call::QuickConnect(workspace, Box::new(request.clone()));
        assert_eq!(
            perform(&server, call.clone()).await,
            Reply::QuickConnected(
                workspace,
                Box::new(request.clone()),
                Ok(Box::new(Connected {
                    site: site.clone(),
                    collection: Some(collection),
                    temporary: false,
                }))
            )
        );

        let server = MockServer::start().await;
        catalog_and_sites(&server, std::slice::from_ref(&site), 1).await;
        assert_eq!(
            perform(&server, call).await,
            Reply::QuickConnected(
                workspace,
                Box::new(request),
                Ok(Box::new(Connected {
                    site,
                    collection: None,
                    temporary: false,
                }))
            )
        );
    }

    /// Responds with a complete API problem document.
    fn problem(status: u16, code: &str) -> ResponseTemplate {
        ResponseTemplate::new(status).set_body_json(json!({
            "type": "about:blank", "title": code, "status": status, "code": code
        }))
    }

    /// A concurrent collection creation is reused, including after a vault refusal.
    #[tokio::test]
    async fn reuses_the_collection_on_retry() {
        let server = MockServer::start().await;
        catalog_and_sites(&server, &[], 2).await;
        let base = workspace_path();
        let workspace = uuid::Uuid::from_u128(1);
        let id = uuid::Uuid::from_u128(2);
        let collection_created = Arc::new(AtomicBool::new(false));
        Mock::given(method("GET"))
            .and(path(format!("{base}/collections")))
            .respond_with({
                let collection_created = collection_created.clone();
                move |_: &wiremock::Request| {
                    let body = if collection_created.load(Ordering::Relaxed) {
                        json!([
                            {"id": uuid::Uuid::from_u128(9), "name": COLLECTION, "parentId": id},
                            {"id": id, "name": "quick connections"}
                        ])
                    } else {
                        json!([])
                    };
                    ResponseTemplate::new(200).set_body_json(body)
                }
            })
            .expect(3)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{base}/collections")))
            .respond_with(move |_: &wiremock::Request| {
                collection_created.store(true, Ordering::Relaxed);
                problem(409, "collection_name_taken")
            })
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{base}/sites")))
            .respond_with(problem(409, "vault_locked"))
            .expect(2)
            .mount(&server)
            .await;
        let mut request = request();
        request.password = "pw".to_owned();
        let call = Call::QuickConnect(workspace, Box::new(request));
        for _ in 0..2 {
            assert!(matches!(
                perform(&server, call.clone()).await,
                Reply::QuickConnected(_, _, Err(error)) if error.code.as_deref() == Some("vault_locked")
            ));
        }
    }

    /// A collection refusal stops the site creation and returns the server failure.
    #[tokio::test]
    async fn reports_collection_failure() {
        let server = MockServer::start().await;
        catalog_and_sites(&server, &[], 1).await;
        let base = workspace_path();
        Mock::given(method("GET"))
            .and(path(format!("{base}/collections")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{base}/collections")))
            .respond_with(problem(403, "forbidden"))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            perform(
                &server,
                Call::QuickConnect(uuid::Uuid::from_u128(1), Box::new(request())),
            )
            .await,
            Reply::QuickConnected(_, _, Err(error)) if error.code.as_deref() == Some("forbidden")
        ));
    }

    /// A temporary connection keeps the password in memory and uses the quick close endpoint.
    #[tokio::test]
    async fn opens_and_closes_a_temporary_connection() {
        let server = MockServer::start().await;
        catalog_and_sites(&server, &[], 2).await;
        let base = workspace_path();
        let workspace = uuid::Uuid::from_u128(1);
        let id = uuid::Uuid::from_u128(4);
        let mut request = request();
        request.save = false;
        assert_eq!(
            perform(
                &server,
                Call::QuickConnect(workspace, Box::new(request.clone()))
            )
            .await,
            Reply::QuickConnected(
                workspace,
                Box::new(request.clone()),
                Err(refused("quick_password_required"))
            )
        );
        request.password = "pw".to_owned();
        let input = site_input(&request, &[connector("sftp", "22")]).expect("settings");
        Mock::given(method("POST"))
            .and(path(format!("{base}/quick-connections")))
            .and(body_json(json!({
                "connector": input.connector, "config": input.config, "secrets": input.secrets
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": id, "name": "example.net", "connector": "sftp", "config": input.config, "createdAt": ""
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("{base}/quick-connections/{id}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let reply = perform(&server, Call::QuickConnect(workspace, Box::new(request))).await;
        assert!(matches!(
            reply,
            Reply::QuickConnected(_, _, Ok(connected)) if connected.temporary && connected.site.id == id
        ));
        assert_eq!(
            perform(&server, Call::CloseQuick(workspace, id)).await,
            Reply::QuickClosed(Ok(()))
        );
    }
}
