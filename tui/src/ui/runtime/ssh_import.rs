//! Reads SSH import inputs on disk and creates the selected site through the API.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use transferly_client::models::SiteInput;
use uuid::Uuid;

use super::{Api, CallError, failure};
use crate::api::SiteAction;
use crate::ui::home::ssh_config::{self, Candidate};

/// Reads the local configuration using the home directory of the current user.
pub(super) async fn scan(home: Option<&Path>) -> Result<Vec<Candidate>, CallError> {
    let home = home.ok_or_else(config_error)?;
    let user = std::env::var("USER")
        .ok()
        .or(std::env::var("USERNAME").ok())
        .unwrap_or_default();
    read_config(home, &home.join(".ssh"), &user)
        .await
        .map_err(|_| config_error())
}

/// Gives disk read failures a translated message that contains no local paths.
fn config_error() -> CallError {
    CallError {
        code: Some("ssh_import_config".to_owned()),
        ..Default::default()
    }
}

/// Expands the top-level includes in place and parses the resulting document.
async fn read_config(home: &Path, ssh: &Path, user: &str) -> std::io::Result<Vec<Candidate>> {
    let root = tokio::fs::read_to_string(ssh.join("config")).await?;
    let mut directives = Vec::new();
    let mut in_match = false;
    for (keyword, values) in ssh_config::directives(&root) {
        match keyword.as_str() {
            "match" => in_match = true,
            "host" => in_match = false,
            "include" if !in_match => {
                for pattern in values {
                    let path = ssh_config::resolve(&pattern, home, ssh);
                    for file in included(&path).await? {
                        let content = tokio::fs::read_to_string(file).await?;
                        for (option, arguments) in ssh_config::directives(&content) {
                            match option.as_str() {
                                "include" => continue,
                                "match" => in_match = true,
                                "host" => in_match = false,
                                _ => {}
                            }
                            directives.push((option, arguments));
                        }
                    }
                }
                continue;
            }
            "include" => continue,
            _ => {}
        }
        directives.push((keyword, values));
    }
    Ok(ssh_config::candidates(directives, home, user))
}

/// Expands star wildcards one path component at a time in lexical order.
async fn included(pattern: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = vec![PathBuf::new()];
    for component in pattern.components() {
        let name = component.as_os_str();
        let wildcard = name.to_string_lossy();
        if !wildcard.contains('*') {
            for path in &mut paths {
                path.push(name);
            }
            continue;
        }
        let mut expanded = Vec::new();
        for directory in paths {
            match tokio::fs::read_dir(directory).await {
                Ok(mut entries) => {
                    while let Some(entry) = entries.next_entry().await? {
                        if matches_star(&wildcard, &entry.file_name().to_string_lossy()) {
                            expanded.push(entry.path());
                        }
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        paths = expanded;
    }
    paths.sort();
    Ok(paths)
}

/// Matches literal text separated by stars within one filename.
fn matches_star(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let mut parts = pattern.split('*');
    let first = parts.next().expect("split always returns a part");
    let last = parts
        .next_back()
        .expect("a wildcard has at least two parts");
    let Some(mut remaining) = name
        .strip_prefix(first)
        .and_then(|name| name.strip_suffix(last))
    else {
        return false;
    };
    for part in parts {
        let Some((_, tail)) = remaining.split_once(part) else {
            return false;
        };
        remaining = tail;
    }
    true
}

/// Reads a private key only for a chosen site and forwards it in the site's secrets.
pub(super) async fn create(
    api: &Api,
    workspace: Uuid,
    candidate: Candidate,
) -> Result<(), CallError> {
    let endpoint = candidate.endpoint;
    let mut config = HashMap::from([
        ("host".to_owned(), endpoint.host),
        ("port".to_owned(), endpoint.port.to_string()),
        ("username".to_owned(), endpoint.user),
    ]);
    if let Some(jump) = candidate.jump {
        config.extend([
            ("jump_host".to_owned(), jump.host),
            ("jump_port".to_owned(), jump.port.to_string()),
            ("jump_username".to_owned(), jump.user),
            ("jump_auth".to_owned(), "password".to_owned()),
        ]);
    }
    let auth = if candidate.identity.is_some() {
        "key"
    } else {
        "password"
    };
    config.insert("auth".to_owned(), auth.to_owned());
    let mut site = SiteInput::new(candidate.alias, "sftp".to_owned(), config);
    if let Some(path) = candidate.identity {
        let key = tokio::fs::read_to_string(path)
            .await
            .map_err(|_| CallError {
                code: Some("ssh_import_key".to_owned()),
                ..Default::default()
            })?;
        site.secrets = Some(HashMap::from([("private_key".to_owned(), key)]));
    }
    api.site_action(workspace, &SiteAction::Create(serde_json::json!(site)))
        .await
        .map_err(failure)
}
