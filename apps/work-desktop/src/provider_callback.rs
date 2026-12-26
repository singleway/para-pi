//! One-shot browser redirect for the desktop that opened the sign-in page.
//! The provider extension on the selected node retains the PKCE verifier.
use reqwest::Url;
use std::{
    io,
    net::{Ipv4Addr, TcpListener},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::{Instant, timeout, timeout_at},
};
use work_core::api::SUBSCRIPTION_URL_LIMIT;

// Registered by the Codex OAuth client. Never bind an address supplied by a node.
const REDIRECT: &str = "http://localhost:1455/auth/callback";
const HEADER_LIMIT: u64 = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    InvalidChallenge,
    Unavailable,
    Expired,
    Declined,
}

pub(super) struct Messages {
    pub(super) received: &'static str,
    pub(super) rejected: &'static str,
}

pub(super) struct Callback {
    listener: TcpListener,
    state: String,
}

fn field(url: &Url, name: &str) -> Option<String> {
    let mut values = url.query_pairs().filter(|(key, _)| key == name);
    let (_, value) = values.next()?;
    (!value.trim().is_empty() && values.next().is_none()).then(|| value.into_owned())
}

fn challenge_state(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    if field(&url, "redirect_uri")? != REDIRECT {
        return None;
    }
    field(&url, "state")
}

impl Callback {
    pub(super) fn bind(url: &str) -> Result<Self, Failure> {
        let state = challenge_state(url).ok_or(Failure::InvalidChallenge)?;
        let port = Url::parse(REDIRECT).unwrap().port().unwrap();
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|_| Failure::Unavailable)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| Failure::Unavailable)?;
        Ok(Self { listener, state })
    }

    pub(super) async fn wait(
        self,
        deadline: Instant,
        messages: Messages,
    ) -> Result<String, Failure> {
        let listener =
            tokio::net::TcpListener::from_std(self.listener).map_err(|_| Failure::Unavailable)?;
        timeout_at(deadline, async {
            loop {
                let (mut socket, _) = listener.accept().await.map_err(|_| Failure::Unavailable)?;
                // Ignore unrelated requests, browser preconnects and stale tabs.
                if let Ok(Ok(Some(result))) = timeout(
                    REQUEST_TIMEOUT,
                    receive(&mut socket, &self.state, &messages),
                )
                .await
                {
                    return result;
                }
            }
        })
        .await
        .map_err(|_| Failure::Expired)?
    }
}

fn parse(request: &str, expected: &str) -> Option<Result<String, Failure>> {
    let mut lines = request.strip_suffix("\r\n\r\n")?.split("\r\n");
    let target = lines
        .next()?
        .strip_prefix("GET ")?
        .strip_suffix(" HTTP/1.1")?;
    let (path, query) = target.split_once('?')?;
    let redirect = Url::parse(REDIRECT).ok()?;
    let authority = redirect.authority();
    if path != redirect.path()
        || REDIRECT.len() + 1 + query.len() > SUBSCRIPTION_URL_LIMIT
        || !query.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
    {
        return None;
    }
    let mut host = None;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("host") && host.replace(value.trim()).is_some() {
            return None;
        }
    }
    if !host?.eq_ignore_ascii_case(authority) {
        return None;
    }
    let callback = format!("{REDIRECT}?{query}");
    let url = Url::parse(&callback).ok()?;
    if field(&url, "state")? != expected {
        return None;
    }
    if url.query_pairs().any(|(name, _)| name == "error") {
        return Some(Err(Failure::Declined));
    }
    field(&url, "code")?;
    Some(Ok(callback))
}

async fn receive(
    socket: &mut TcpStream,
    expected: &str,
    messages: &Messages,
) -> io::Result<Option<Result<String, Failure>>> {
    let mut reader = BufReader::new(socket.take(HEADER_LIMIT));
    let mut request = String::new();
    while reader.read_line(&mut request).await? > 0 {
        if request.ends_with("\r\n\r\n") {
            break;
        }
    }
    let result = parse(&request, expected);
    let (status, text) = if matches!(result, Some(Ok(_))) {
        ("200 OK", messages.received)
    } else {
        ("400 Bad Request", messages.rejected)
    };
    // Never echo the URL, code or state back to the browser.
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    );
    let _ = reader
        .into_inner()
        .into_inner()
        .write_all(response.as_bytes())
        .await;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    const MESSAGES: Messages = Messages {
        received: "已收到授权",
        rejected: "Invalid callback",
    };

    fn attempt() -> (Callback, SocketAddr) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        (
            Callback {
                listener,
                state: "current".into(),
            },
            addr,
        )
    }

    fn request(query: &str) -> String {
        format!("GET /auth/callback?{query} HTTP/1.1\r\nHost: localhost:1455\r\n\r\n")
    }

    #[test]
    fn challenge_requires_one_state_and_the_registered_redirect() {
        let base = "https://auth.openai.com/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback";
        assert_eq!(
            challenge_state(&format!("{base}&state=current")).as_deref(),
            Some("current")
        );
        assert!(challenge_state(base).is_none());
        for suffix in ["state=", "state=a&state=b", "redirect_uri=other&state=a"] {
            assert!(challenge_state(&format!("{base}&{suffix}")).is_none());
        }
        assert!(
            challenge_state(&format!(
                "{}&state=current",
                base.replace("localhost", "other.example")
            ))
            .is_none()
        );
    }

    #[test]
    fn callback_rejects_wrong_host_path_state_and_duplicate_parameters() {
        let valid = request("code=fake&state=current");
        for invalid in [
            valid.replace("localhost", "other.example"),
            valid.replace("Host:", "Host: localhost:1455\r\nHost:"),
            valid.replace("/auth/callback", "/other"),
            valid.replace("GET", "POST"),
            request("code=fake"),
            request("code=fake&state=old"),
            request("code=fake&state=current&state=current"),
            request("code=one&code=two&state=current"),
            request("code=&state=current"),
            request(&format!(
                "state=current&code={}",
                "a".repeat(SUBSCRIPTION_URL_LIMIT)
            )),
        ] {
            assert!(parse(&invalid, "current").is_none());
        }
        assert_eq!(
            parse(&request("error=access_denied&state=current"), "current"),
            Some(Err(Failure::Declined))
        );
    }

    #[tokio::test]
    async fn localhost_receives_one_matching_redirect_without_echoing_credentials() {
        let (callback, address) = attempt();
        let task = tokio::spawn(callback.wait(Instant::now() + Duration::from_secs(5), MESSAGES));
        for (state, status) in [("stale", "400"), ("current", "200")] {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream
                .write_all(request(&format!("code=private%2Bcode&state={state}")).as_bytes())
                .await
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
            assert!(response.contains("Cache-Control: no-store"));
            assert!(!response.contains("private") && !response.contains(state));
            if status == "200" {
                assert!(response.ends_with(MESSAGES.received));
            }
        }
        assert_eq!(
            task.await.unwrap().unwrap(),
            format!("{REDIRECT}?code=private%2Bcode&state=current")
        );
        assert!(TcpStream::connect(address).await.is_err());
    }

    async fn assert_released(address: SocketAddr) {
        // Other tests can briefly hold a loopback socket across fork/exec.
        // A leaked listener must still fail within a bounded wait.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match TcpListener::bind(address) {
                Ok(_) => return,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse && Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => panic!("could not rebind callback listener: {e}"),
            }
        }
    }

    #[tokio::test]
    async fn expired_or_cancelled_login_releases_the_port() {
        let (callback, address) = attempt();
        assert_eq!(
            callback.wait(Instant::now(), MESSAGES).await,
            Err(Failure::Expired)
        );
        assert_released(address).await;
        let (callback, address) = attempt();
        let wait = tokio::spawn(callback.wait(Instant::now() + Duration::from_secs(30), MESSAGES));
        drop(crate::data::AbortRead(wait.abort_handle()));
        assert!(wait.await.unwrap_err().is_cancelled());
        assert_released(address).await;
    }
}
