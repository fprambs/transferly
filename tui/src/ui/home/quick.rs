//! The quick connection form and its parsed address.

use super::{
    Ask, Call, CallError, Constraint, Frame, Home, Input, KeyCode, KeyEvent, Layout, Line, Look,
    Overlay, Paragraph, Side, Site, Uuid, centered, error_line, field, highlight, popup,
};

/// An address to open through the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The requested protocol.
    pub(crate) scheme: String,
    /// The host or IP address, without IPv6 brackets.
    pub(crate) host: String,
    /// The port explicitly present in the address.
    pub(crate) port: Option<u16>,
    /// The username, empty when omitted.
    pub(crate) user: String,
    /// The remote path, defaulting to root.
    pub(crate) path: String,
}

impl Address {
    /// Parses the address using an internal scheme with no reserved port, so the catalog can provide defaults.
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let (scheme, rest) = value
            .split_once("://")
            .filter(|(scheme, _)| !scheme.contains('/'))
            .unwrap_or(("sftp", value));
        let scheme = scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "sftp" | "ftp" | "ftps")
            || rest.starts_with('/')
            || rest.chars().any(char::is_control)
        {
            return None;
        }
        let url = url::Url::parse(&format!("sftp://{rest}")).ok()?;
        if url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port() == Some(0)
        {
            return None;
        }
        let host = url::Host::parse(url.host_str()?).ok()?.to_string();
        let host = host.trim_matches(['[', ']']).to_owned();
        Some(Self {
            scheme,
            host,
            port: url.port(),
            user: decode(url.username())?,
            path: decode(if url.path().is_empty() {
                "/"
            } else {
                url.path()
            })?,
        })
    }
}

/// Decodes URL escapes in a username or path. A plus is a literal plus in both.
fn decode(value: &str) -> Option<String> {
    let mut bytes = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = hex(bytes.next()?)?;
            let low = hex(bytes.next()?)?;
            high * 16 + low
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

/// The value of an ASCII hexadecimal digit.
fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// A validated quick connection submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The destination to open.
    pub(crate) address: Address,
    /// The supplied remote password, empty when omitted.
    pub(crate) password: String,
    /// Whether to create a saved site for a new destination.
    pub(crate) save: bool,
}

/// A site ready to open, and whether it belongs in the workspace tree.
#[derive(Debug, Clone, PartialEq)]
pub struct Connected {
    /// The settings and identifier used by file operations.
    pub(crate) site: Site,
    /// The saved collection, when returned by the server.
    pub(crate) collection: Option<super::Collection>,
    /// Whether the server keeps this connection only in memory.
    pub(crate) temporary: bool,
}

/// The fields and focus of the quick connection popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    address: Input,
    password: Input,
    save: bool,
    focus: usize,
    error: Option<String>,
    busy: bool,
}

impl Form {
    /// Inserts clipboard text into the focused field.
    pub(super) fn paste(&mut self, text: &str) {
        if !self.busy && self.focus < 2 {
            self.input().insert(text);
        }
    }

    /// The field currently taking text.
    fn input(&mut self) -> &mut Input {
        if self.focus == 0 {
            &mut self.address
        } else {
            &mut self.password
        }
    }

    /// Draws the form with the password concealed.
    pub(super) fn render(&self, frame: &mut Frame, look: &Look) {
        let (messages, palette) = (&look.messages, &look.palette);
        let area = centered(frame.area(), 62, 12);
        let inside = popup(
            frame,
            area,
            &messages.get("commands.connect"),
            &messages.get("quick.keys"),
            palette,
        );
        let [address, password, save, message] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(2),
        ])
        .areas(inside);
        field(
            frame,
            address,
            palette,
            "sftp://user@host:port/path",
            &self.address,
            self.focus == 0 && !self.busy,
        );
        field(
            frame,
            password,
            palette,
            &messages.get("quick.password"),
            &self.password.masked(),
            self.focus == 1 && !self.busy,
        );
        let checkbox = if self.save { "[x]" } else { "[ ]" };
        let label = format!("{checkbox} {}", messages.get("quick.save"));
        let label = Line::from(label);
        let label = if self.focus == 2 {
            highlight(label, palette)
        } else {
            label
        };
        frame.render_widget(Paragraph::new(label), save);
        if self.busy {
            frame.render_widget(Paragraph::new(messages.get("quick.connecting")), message);
        } else if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(error_line(error, palette)).wrap(super::Wrap { trim: true }),
                message,
            );
        }
    }
}

impl Home {
    /// Opens a quick connection form, optionally prefilled from the command line.
    pub(super) fn quick_form(&mut self, value: &str) {
        self.overlay = Some(Overlay::Quick(Box::new(Form {
            address: Input::with(value),
            password: Input::default(),
            save: true,
            focus: 0,
            error: None,
            busy: false,
        })));
    }

    /// Edits or submits the quick connection form.
    pub(super) fn quick_key(
        &mut self,
        key: KeyEvent,
        mut form: Box<Form>,
        look: &Look,
    ) -> Vec<Ask> {
        let mut asks = Vec::new();
        if !form.busy {
            match key.code {
                KeyCode::Esc => return asks,
                KeyCode::Tab => form.focus = (form.focus + 1) % 3,
                KeyCode::BackTab => form.focus = (form.focus + 2) % 3,
                KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if form.focus == 2 => {
                    form.save = !form.save;
                }
                KeyCode::Enter => match (self.workspace, Address::parse(form.address.value())) {
                    (None, _) => form.error = Some(look.messages.get("quick.workspace")),
                    (_, None) => form.error = Some(look.messages.get("quick.address")),
                    (Some(workspace), Some(address)) => {
                        form.busy = true;
                        form.error = None;
                        asks.push(Ask::Call(Call::QuickConnect(
                            workspace,
                            Box::new(Request {
                                address,
                                password: form.password.value().to_owned(),
                                save: form.save,
                            }),
                        )));
                    }
                },
                _ if form.focus < 2 => {
                    form.input().handle(key);
                }
                _ => {}
            }
        }
        self.overlay = Some(Overlay::Quick(form));
        asks
    }

    /// Applies a quick connection result to the right panel.
    pub(super) fn quick_connected(
        &mut self,
        workspace: Uuid,
        request: Box<Request>,
        outcome: Result<Box<Connected>, CallError>,
        look: &Look,
    ) -> Vec<Ask> {
        if self.workspace != Some(workspace) {
            return Vec::new();
        }
        let mut form = match self.overlay.take() {
            Some(Overlay::Quick(form)) => form,
            overlay => {
                self.overlay = overlay;
                return Vec::new();
            }
        };
        match outcome {
            Ok(connected) => {
                let id = connected.site.id;
                if connected.temporary {
                    self.temporary_site = Some(connected.site);
                } else {
                    self.sites.retain(|site| site.id != id);
                    self.sites.push(connected.site);
                    if let Some(collection) = connected.collection
                        && !self
                            .collections
                            .iter()
                            .any(|known| known.id == collection.id)
                    {
                        self.collections.push(collection);
                    }
                }
                self.open_site(id, Some(request.address.path))
            }
            Err(error) if error.code.as_deref() == Some("vault_locked") => {
                self.quick_pending = Some((request, form));
                self.trouble(&error, look)
            }
            Err(error) if matches!(error.code.as_deref(), Some("unauthenticated" | "http_404")) => {
                self.trouble(&error, look)
            }
            Err(error) => {
                form.busy = false;
                form.error = Some(super::explain(&error, look));
                self.overlay = Some(Overlay::Quick(form));
                Vec::new()
            }
        }
    }

    /// Closes a temporary connection, or disconnects a saved site.
    pub(super) fn disconnect_connection(&mut self, side: Side) -> Option<Ask> {
        if side == Side::Right
            && let (Some(workspace), Some(site)) = (self.workspace, &self.temporary_site)
            && self.right.source().and_then(super::Source::site) == Some(site.id)
        {
            let id = site.id;
            self.temporary_site = None;
            return Some(Ask::Call(Call::CloseQuick(workspace, id)));
        }
        self.files(side, super::Op::Disconnect)
    }
}

#[cfg(test)]
mod tests {
    use super::Address;

    /// Parses optional address parts, preserves explicit ports and decodes escaped text.
    #[test]
    fn parses_addresses() {
        for (text, scheme, host, port, user, path) in [
            ("server.example", "sftp", "server.example", None, "", "/"),
            (
                "user@SERVER:2200",
                "sftp",
                "server",
                Some(2200),
                "user",
                "/",
            ),
            (
                "sftp://a%40b@[2001:db8::1]:2222/a%20b+%2F",
                "sftp",
                "2001:db8::1",
                Some(2222),
                "a@b",
                "/a b+/",
            ),
            ("ftp://u@server:21/", "ftp", "server", Some(21), "u", "/"),
            ("FTPS://u@server/path", "ftps", "server", None, "u", "/path"),
            ("u@server/a://b", "sftp", "server", None, "u", "/a://b"),
        ] {
            assert_eq!(
                Address::parse(text),
                Some(Address {
                    scheme: scheme.to_owned(),
                    host: host.to_owned(),
                    port,
                    user: user.to_owned(),
                    path: path.to_owned(),
                }),
                "{text}"
            );
        }
    }

    /// Rejects addresses with unsupported or ambiguous components.
    #[test]
    fn rejects_invalid_addresses() {
        for text in [
            "",
            "https://server",
            "sftp:///file",
            "u@ser\nver",
            "u:p@server",
            "server:0",
            "server:65536",
            "server?query",
            "server#fragment",
            "2001:db8::1",
            "server/%",
            "server/%1",
            "server/%gg",
            "server/%ff",
        ] {
            assert_eq!(Address::parse(text), None, "{text}");
        }
    }
}
