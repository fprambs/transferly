//! Parses explicit SSH aliases into candidates for SFTP import.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// An SSH endpoint, including the account and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The address used to connect.
    pub host: String,
    /// The SSH port.
    pub port: u16,
    /// The login name.
    pub user: String,
}

/// A named SFTP connection found in the local SSH configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The literal SSH alias.
    pub alias: String,
    /// The destination.
    pub endpoint: Endpoint,
    /// The configured private key path.
    pub identity: Option<PathBuf>,
    /// The first SSH jump host.
    pub jump: Option<Endpoint>,
}

/// A directive and its arguments with comments and quoting removed.
pub(crate) type Directive = (String, Vec<String>);

/// Splits a line into an option and its arguments.
fn tokenize(line: &str) -> Vec<String> {
    let line = line.trim_start();
    let end = line.find(|character: char| character.is_whitespace() || character == '=');
    let (keyword, rest) = line.split_at(end.unwrap_or(line.len()));
    let mut tokens = vec![keyword.to_ascii_lowercase()];
    let mut token = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for character in rest.trim_start().trim_start_matches('=').chars() {
        match character {
            character if escaped => {
                token.push(character);
                escaped = false;
            }
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted => break,
            character if character.is_whitespace() && !quoted => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            character => token.push(character),
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

/// Reads directives from a configuration file in their original order.
pub(crate) fn directives(config: &str) -> impl Iterator<Item = Directive> + '_ {
    config.lines().filter_map(|line| {
        let mut tokens = tokenize(line).into_iter();
        let keyword = tokens.next().expect("tokenizer always supplies an option");
        let values = tokens.collect::<Vec<_>>();
        (!keyword.is_empty() && !keyword.starts_with('#') && !values.is_empty())
            .then_some((keyword, values))
    })
}

/// Resolves a leading tilde and otherwise uses the given base for relative paths.
pub(crate) fn resolve(path: &str, home: &Path, base: &Path) -> PathBuf {
    if path == "~" {
        home.to_owned()
    } else if let Some(tail) = path.strip_prefix("~/") {
        home.join(tail)
    } else {
        base.join(path)
    }
}

/// Finds literal aliases and applies the first value for each option.
pub(crate) fn candidates(
    directives: Vec<Directive>,
    home: &Path,
    default_user: &str,
) -> Vec<Candidate> {
    let mut blocks = vec![(Vec::new(), HashMap::new())];
    let mut aliases = Vec::<String>::new();
    for (keyword, values) in directives {
        match keyword.as_str() {
            "host" => {
                for alias in &values {
                    if !alias.contains(['*', '?', '!'])
                        && !aliases
                            .iter()
                            .any(|saved| saved.eq_ignore_ascii_case(alias))
                    {
                        aliases.push(alias.clone());
                    }
                }
                blocks.push((values, HashMap::new()));
            }
            "match" => blocks.push((Vec::new(), HashMap::new())),
            _ => {
                let (_, options) = blocks.last_mut().expect("global block exists");
                options.entry(keyword).or_insert_with(|| values[0].clone());
            }
        }
    }
    let options = |alias: &str| {
        let mut result = HashMap::new();
        for (index, (patterns, options)) in blocks.iter().enumerate() {
            if index == 0
                || patterns
                    .iter()
                    .any(|pattern| pattern.eq_ignore_ascii_case(alias))
            {
                for (keyword, value) in options {
                    result.entry(keyword.as_str()).or_insert(value.as_str());
                }
            }
        }
        result
    };
    let endpoint = |alias: &str| {
        let options = options(alias);
        Endpoint {
            host: options.get("hostname").copied().unwrap_or(alias).to_owned(),
            port: port(options.get("port").copied(), 22),
            user: options
                .get("user")
                .copied()
                .unwrap_or(default_user)
                .to_owned(),
        }
    };
    aliases
        .into_iter()
        .filter_map(|alias| {
            let endpoint_value = endpoint(&alias);
            if git_host(&alias) || git_host(&endpoint_value.host) {
                return None;
            }
            let options = options(&alias);
            let identity = options
                .get("identityfile")
                .filter(|path| !path.eq_ignore_ascii_case("none"))
                .map(|path| resolve(path, home, home));
            let jump = options
                .get("proxyjump")
                .and_then(|spec| jump(spec, &endpoint));
            Some(Candidate {
                alias,
                endpoint: endpoint_value,
                identity,
                jump,
            })
        })
        .collect()
}

/// Recognizes Git hosting addresses, including an optional DNS root dot.
fn git_host(host: &str) -> bool {
    [
        "github.com",
        "gitlab.com",
        "bitbucket.org",
        "ssh.dev.azure.com",
    ]
    .iter()
    .any(|git| host.trim_end_matches('.').eq_ignore_ascii_case(git))
}

/// Interprets a port, using the fallback for a missing or invalid value.
fn port(value: Option<&str>, fallback: u16) -> u16 {
    value
        .and_then(|value| value.parse().ok())
        .filter(|port| *port > 0)
        .unwrap_or(fallback)
}

/// Resolves the first hop, allowing explicit user and port to override its alias.
fn jump(spec: &str, endpoint: &impl Fn(&str) -> Endpoint) -> Option<Endpoint> {
    let first = spec.split(',').next().unwrap_or_default();
    if first.is_empty() || first.eq_ignore_ascii_case("none") {
        return None;
    }
    let (user, address) = first
        .split_once('@')
        .map_or((None, first), |(user, address)| (Some(user), address));
    let (host, number) = if let Some((host, suffix)) = address
        .strip_prefix('[')
        .and_then(|value| value.split_once(']'))
    {
        (host, suffix.strip_prefix(':'))
    } else if address.matches(':').count() == 1 {
        let (host, number) = address.split_once(':').expect("one colon");
        (host, Some(number))
    } else {
        (address, None)
    };
    let mut jump = endpoint(host);
    jump.port = port(number, jump.port);
    if let Some(user) = user {
        user.clone_into(&mut jump.user);
    }
    Some(jump)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Literal aliases inherit the first values and ignore wildcard and Match blocks.
    #[test]
    fn parses_named_hosts() {
        let fixture = r#"
            # Only explicit hosts become candidates.
            HoSt=web "web-alt" web* ?web !web
                HostName = "web.example" # trailing comment
                Port=2222
                USER deploy
                IdentityFile "~/.ssh/key # one"
                ProxyJump jump-user@bastion:2200,ignored
            Host WEB
                User ignored
                Port 2022
            Host *
                HostName ignored
            Match all
                HostName ignored
                User ignored
            host bastion
                HostName jump.example
                User jump-default
                Port 2211
                IdentityFile none
            Host local
                ProxyJump bastion
                IdentityFile "key\"two"
            Host other
                Port 0
                ProxyJump NONE
            Host ipv6
                ProxyJump alice@[::1]:2244
            Host invalid
                Port invalid
                ProxyJump 2001:db8::1
            Host github.com gitlab.com bitbucket.org ssh.dev.azure.com
            Host git
                HostName GITHUB.COM.
        "#;
        let home = Path::new("/home/ana");
        let result = candidates(directives(fixture).collect(), home, "ana");
        let aliases: Vec<_> = result.iter().map(|row| row.alias.as_str()).collect();
        assert_eq!(
            aliases,
            [
                "web", "web-alt", "bastion", "local", "other", "ipv6", "invalid"
            ]
        );
        assert_eq!(result[0].endpoint, result[1].endpoint);
        assert_eq!(result[0].endpoint.host, "web.example");
        assert_eq!(result[0].endpoint.user, "deploy");
        assert_eq!(result[0].endpoint.port, 2222);
        assert_eq!(result[0].identity, Some(home.join(".ssh/key # one")));
        assert_eq!(
            result[0].jump,
            Some(Endpoint {
                host: "jump.example".to_owned(),
                port: 2200,
                user: "jump-user".to_owned()
            })
        );
        assert_eq!(result[2].identity, None);
        assert_eq!(result[3].jump, Some(result[2].endpoint.clone()));
        assert_eq!(result[3].identity, Some(home.join("key\"two")));
        assert_eq!(result[4].endpoint.port, 22);
        assert_eq!(result[4].jump, None);
        assert_eq!(
            result[5]
                .jump
                .as_ref()
                .map(|jump| (jump.host.as_str(), jump.port)),
            Some(("::1", 2244))
        );
        assert_eq!(
            result[6].jump.as_ref().map(|jump| jump.host.as_str()),
            Some("2001:db8::1")
        );
        assert_eq!(resolve("~", home, Path::new("/tmp")), home);
        assert_eq!(resolve("/abs/key", home, home), Path::new("/abs/key"));
    }
}
