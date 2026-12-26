//! Credentials passed only between the remote transport and the OS vault.
use super::{InvitationBridge, NodeAuthorization, NodeOpenError};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use work_client::{AuthState, PinnedSession, WorkClient};
use work_host::node_client::{self, Connection};
use work_viewmodel::connection::sync_read;
use zeroize::Zeroizing;

pub(crate) enum Login {
    Plain(Option<InvitationBridge>),
    Code(NodeAuthorization),
    Resume(Grant),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Grant {
    // Passwords already have their own address- and identity-scoped keyring entry.
    SavedPassword,
    PinnedPassword {
        pin: String,
        bridge: Option<InvitationBridge>,
    },
    Session(PinnedSession),
    Device {
        pin: String,
        bridge: Option<InvitationBridge>,
        key: Vec<u8>,
    },
}

impl Grant {
    pub(crate) fn pin(&self) -> Option<&str> {
        match self {
            Self::SavedPassword => None,
            Self::Session(saved) => Some(saved.pin()),
            Self::Device { pin, .. } | Self::PinnedPassword { pin, .. } => Some(pin),
        }
    }

    pub(crate) fn bridge(&self) -> Option<InvitationBridge> {
        match self {
            Self::Device { bridge, .. } | Self::PinnedPassword { bridge, .. } => bridge.clone(),
            _ => None,
        }
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        if let Self::Device { key, .. } = self {
            key.zeroize();
        }
    }
}

pub(super) struct Authorized {
    pub client: WorkClient,
    pub connection: Connection,
    pub auth: AuthState,
    pub pin: Option<String>,
    pub grant: Option<Grant>,
}

/// Never replay a login to test whether a temporary outage has ended.
pub(super) async fn check_login(
    client: &WorkClient,
    expected: &str,
) -> Result<bool, NodeOpenError> {
    let Ok(actual) = sync_read(|| client.public_node_identity()).await else {
        return Ok(false);
    };
    if actual != expected {
        return Err(NodeOpenError::IdentityChanged);
    }
    Ok(sync_read(|| client.auth())
        .await
        .is_ok_and(|state| state.authenticated))
}

pub(super) async fn sign_in(
    client: &WorkClient,
    value: &str,
    code: Option<&str>,
) -> Result<AuthState, NodeOpenError> {
    use work_client::ClientError;
    use work_viewmodel::connection::with_timeout;
    // The node's POST /auth consumes a verification code and counts against its
    // login limit. Retry only the cookie confirmation GET on a lost response.
    match with_timeout(client.login_with_code(value, code)).await {
        Ok(Ok(auth)) => return Ok(auth),
        Ok(Err(ClientError::Api { status, .. })) => match status.as_u16() {
            401 => return Err(NodeOpenError::LoginRejected),
            403 => return Err(NodeOpenError::AccessDenied),
            428 => return Err(NodeOpenError::VerificationCodeRequired),
            429 => return Err(NodeOpenError::RateLimited),
            408 | 502..=504 => (),
            _ => return Err(NodeOpenError::LoginUnconfirmed),
        },
        Ok(Err(ClientError::Http(_))) | Err(_) => (),
        Ok(Err(_)) => return Err(NodeOpenError::LoginUnconfirmed),
    }
    with_timeout(sync_read(|| client.auth()))
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|auth| auth.authenticated)
        .ok_or(NodeOpenError::LoginUnconfirmed)
}

pub(super) async fn route(
    origin: &str,
    pin: Option<&str>,
    bridge: Option<&InvitationBridge>,
) -> Result<(WorkClient, Connection), NodeOpenError> {
    if let Some(bridge) = bridge {
        let client =
            WorkClient::new_with_certificate_pin(origin, pin.ok_or(NodeOpenError::ResumeFailed)?)
                .map_err(|_| NodeOpenError::ResumeFailed)?;
        Ok(node_client::connect_invitation(client, origin, bridge).await?)
    } else {
        Ok(node_client::connect(origin, pin).await?)
    }
}

fn device_key(bytes: &[u8]) -> Result<(Ed25519KeyPair, [u8; 32]), NodeOpenError> {
    let key = Ed25519KeyPair::from_pkcs8(bytes).map_err(|_| NodeOpenError::ResumeFailed)?;
    let public = key
        .public_key()
        .as_ref()
        .try_into()
        .map_err(|_| NodeOpenError::ResumeFailed)?;
    Ok((key, public))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) async fn authorize(
    origin: &str,
    code: NodeAuthorization,
) -> Result<Authorized, NodeOpenError> {
    let denied = || NodeOpenError::AuthorizationFailed;
    if code.expired() {
        return Err(denied());
    }
    let pin = code.certificate_pin.clone();
    let (mut client, mut connection) =
        route(origin, pin.as_deref(), code.invitation.as_ref()).await?;
    if sync_read(|| client.qr_authorization_node())
        .await
        .ok()
        .flatten()
        .as_deref()
        != Some(&code.node_id)
        || code.expired()
    {
        return Err(denied());
    }
    let (auth, grant) = if code.invitation.is_some() || (code.pairing && code.remember) {
        let document =
            Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| denied())?;
        let bytes = Zeroizing::new(document.as_ref().to_vec());
        let (_, public) = device_key(&bytes)?;
        let (auth, bridge) = if let Some(temporary) = &code.invitation {
            let stable = client
                .redeem_device_invitation(&code.ticket, &public)
                .await
                .map_err(|_| denied())?;
            if stable.channel == temporary.channel {
                return Err(denied());
            }
            (client, connection) = node_client::connect_invitation(client, origin, &stable).await?;
            let auth = client.auth().await.map_err(|_| denied())?;
            (auth, Some(stable))
        } else {
            let auth = client
                .pair_desktop(&code.ticket, &public)
                .await
                .map_err(|_| denied())?;
            (auth, code.bridge)
        };
        let pin = pin.clone().ok_or_else(denied)?;
        (
            auth,
            code.remember.then(|| Grant::Device {
                pin,
                bridge,
                key: bytes.to_vec(),
            }),
        )
    } else {
        let auth = client
            .redeem_qr_authorization(&code.ticket)
            .await
            .map_err(|_| denied())?;
        let grant = if code.remember {
            client.pinned_session(now()).map(Grant::Session)
        } else {
            None
        };
        (auth, grant)
    };
    if !auth.authenticated {
        return Err(denied());
    }
    Ok(Authorized {
        client,
        connection,
        auth,
        pin,
        grant,
    })
}

pub(super) async fn resume(
    origin: &str,
    node: &str,
    grant: &Grant,
) -> Result<Authorized, NodeOpenError> {
    let (pin, bridge) = match grant {
        Grant::Session(session) => (session.pin(), None),
        Grant::Device { pin, bridge, .. } => (pin.as_str(), bridge.as_ref()),
        Grant::SavedPassword | Grant::PinnedPassword { .. } => {
            return Err(NodeOpenError::ResumeFailed);
        }
    };
    let (client, connection) = route(origin, Some(pin), bridge).await?;
    let auth = match grant {
        Grant::Session(saved) => client.resume_pinned_session(saved, node, now()).await,
        Grant::Device { key, .. } => {
            let (key, public) = device_key(key)?;
            client
                .renew_desktop(node, &public, |message| key.sign(message).as_ref().to_vec())
                .await
        }
        Grant::SavedPassword | Grant::PinnedPassword { .. } => {
            return Err(NodeOpenError::ResumeFailed);
        }
    }
    .map_err(|_| NodeOpenError::ResumeFailed)?;
    Ok(Authorized {
        client,
        connection,
        auth,
        pin: Some(pin.to_owned()),
        grant: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    const LOGGED_IN: &str = r#"{"required":true,"authenticated":true}"#;
    const EXPIRED: &str = r#"{"required":true,"authenticated":false}"#;
    const IDENTITY: &str = r#"{"ok":true,"nodeId":"test-node"}"#;

    fn serve(
        replies: Vec<(&'static str, u16, &'static str, bool)>,
    ) -> (WorkClient, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client =
            WorkClient::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = thread::spawn(move || {
            for (method, status, body, expect_cookie) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut input = BufReader::new(&stream);
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), format!("{method} HTTP/1.1"));
                let mut cookie = false;
                let mut size = 0;
                loop {
                    line.clear();
                    assert_ne!(input.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    let header = line.to_ascii_lowercase();
                    cookie |= header.starts_with("cookie:");
                    if let Some(value) = header.strip_prefix("content-length:") {
                        size = value.trim().parse::<usize>().unwrap();
                    }
                }
                assert_eq!(cookie, expect_cookie);
                input.read_exact(&mut vec![0; size]).unwrap();
                let set_cookie = if method.starts_with("POST") && status == 200 {
                    "Set-Cookie: test-session=fixture; Path=/; HttpOnly\r\n"
                } else {
                    ""
                };
                write!(stream,"HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\n{set_cookie}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        (client, server)
    }

    #[test]
    fn reconnect_verifies_identity_without_cookies_and_never_replays_login() {
        let (client, server) = serve(vec![
            ("POST /api/v1/auth", 200, LOGGED_IN, false),
            ("GET /api/v1/auth", 503, "{}", true),
            ("GET /api/v1/auth", 200, LOGGED_IN, true),
            ("GET /api/v1/health", 200, IDENTITY, false),
            ("GET /api/v1/auth", 503, "{}", true),
            ("GET /api/v1/auth", 200, LOGGED_IN, true),
            ("GET /api/v1/health", 200, IDENTITY, false),
            ("GET /api/v1/auth", 200, EXPIRED, true),
            ("GET /api/v1/health", 200, IDENTITY, false),
        ]);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                assert!(sign_in(&client, "fixture", None).await.is_ok());
                assert!(matches!(check_login(&client, "test-node").await, Ok(true)));
                assert!(matches!(check_login(&client, "test-node").await, Ok(false)));
                assert!(matches!(
                    check_login(&client, "other-node").await,
                    Err(NodeOpenError::IdentityChanged)
                ));
            });
        server.join().unwrap();
    }

    #[test]
    fn only_a_rejected_password_requests_reentry() {
        let (client, server) = serve(
            [401, 403, 428, 429, 500]
                .map(|code| ("POST /api/v1/auth", code, "{}", false))
                .into(),
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let login = || sign_in(&client, "fixture", None);
                assert!(matches!(login().await, Err(NodeOpenError::LoginRejected)));
                assert!(matches!(login().await, Err(NodeOpenError::AccessDenied)));
                assert!(matches!(
                    login().await,
                    Err(NodeOpenError::VerificationCodeRequired)
                ));
                assert!(matches!(login().await, Err(NodeOpenError::RateLimited)));
                assert!(matches!(
                    login().await,
                    Err(NodeOpenError::LoginUnconfirmed)
                ));
            });
        server.join().unwrap();
    }
}
