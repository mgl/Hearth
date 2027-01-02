use super::*;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const RELAY: &str = "relay.example:443";

fn proxy(https: &str, no: &str) -> Option<Proxy> {
    Proxy::matching(&Matcher::builder().https(https).no(no).build_lossy(), RELAY)
}

/// How the system's proxies are signed in to.
fn session() -> Login {
    if cfg!(windows) {
        Login::Session
    } else {
        Login::None
    }
}

fn login(user: &str, secret: &str) -> Login {
    Login::Password(Credentials {
        user: user.into(),
        password: secret.into(),
    })
}

fn at(addr: &str, login: Login) -> Proxy {
    Proxy {
        addr: addr.into(),
        login,
    }
}

#[test]
fn takes_http_proxies_for_the_relay() {
    assert_eq!(proxy("", ""), None);
    for (url, addr) in [
        ("http://proxy.corp:3128", "proxy.corp:3128"),
        ("proxy.corp:3128", "proxy.corp:3128"),
        ("http://proxy.corp", "proxy.corp:80"),
        ("http://[::1]:8080", "[::1]:8080"),
    ] {
        assert_eq!(proxy(url, ""), Some(at(addr, session())), "{url}");
    }
    assert_eq!(
        proxy("http://CORP%5CAladdin:open%20s:same@proxy:8080", ""),
        Some(at("proxy:8080", login("CORP\\Aladdin", "open s:same")))
    );
    for other in ["socks5://proxy:1080", "https://proxy:443"] {
        assert_eq!(proxy(other, ""), None, "{other}");
    }
    assert_eq!(proxy("http://proxy:3128", "example"), None);
    assert_eq!(proxy("http://proxy:3128", "*"), None);
    assert!(proxy("http://proxy:3128", "ample").is_some());
    assert!(exempts("other,example", RELAY));
    assert!(!exempts("other", RELAY));
}

#[tokio::test]
async fn the_settings_decide() {
    let mut p = ProxySettings {
        mode: ProxyMode::Off,
        address: " http://proxy.corp:3128/".into(),
        user: String::new(),
        password: "unused".into(),
    };
    assert_eq!(Route::find(&p, RELAY).await, [Route::Direct]);
    p.mode = ProxyMode::Manual;
    let via = |login| [Route::Proxy(at("proxy.corp:3128", login))];
    assert_eq!(Route::find(&p, RELAY).await, via(session()));
    p.user = "CORP\\Aladdin".into();
    p.password = "open s:same".into();
    let login = login("CORP\\Aladdin", "open s:same");
    assert_eq!(Route::find(&p, RELAY).await, via(login));
    // rather nothing than direct
    p.address = "socks5://proxy:1080".into();
    assert_eq!(Route::find(&p, RELAY).await, []);
}

#[test]
fn the_environment_comes_before_the_system() {
    let settled =
        |name: &str, value: &str| settled(|n| (n == name).then(|| value.to_string()), RELAY);
    for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        assert!(settled(name, "http://proxy"), "{name}");
        assert!(!settled(name, ""), "{name}");
    }
    assert!(!settled("HTTP_PROXY", "http://proxy"));
    assert!(settled("NO_PROXY", "example"));
    assert!(settled("no_proxy", "example"));
    assert!(!settled("NO_PROXY", "other"));
}

#[test]
fn the_system_answers_before_its_fixed_proxy() {
    let fixed = Matcher::builder().https("http://fixed:1").build_lossy();
    let choose = |proxies: &[&str], discovered| {
        let proxies = proxies.iter().map(|p| p.to_string()).collect();
        let found = system::Found {
            proxies,
            discovered,
        };
        Route::choose(&found, &fixed, RELAY)
    };
    let via = |addr, login| Route::Proxy(at(addr, login));
    assert_eq!(choose(&[], false), [via("fixed:1", session())]);
    assert_eq!(
        choose(&["http://a:1", "b:2", "socks5://c:3", "direct://"], false),
        [via("a:1", session()), via("b:2", session()), Route::Direct]
    );
    // nothing it named can tunnel
    assert_eq!(
        choose(&["socks5://c:3"], false),
        [via("fixed:1", session())]
    );
    // no proof of who the user is for a script anyone could announce
    assert_eq!(choose(&["a:1"], true), [via("a:1", Login::None)]);
    assert_eq!(choose(&["a:1"; 9], false).len(), 4);
    let none = Matcher::builder().build_lossy();
    let found = system::Found::default();
    assert_eq!(Route::choose(&found, &none, RELAY), [Route::Direct]);
}

/// A proxy that gives these answers, each to one request; "" closes the
/// connection and takes the next one. Returns the `Proxy-Authorization` of
/// the requests.
async fn answering(
    login: Login,
    answers: &'static [&'static str],
) -> (Proxy, JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let run = async move {
        let mut seen = Vec::new();
        let mut s = l.accept().await.unwrap().0;
        for answer in answers {
            if answer.is_empty() {
                s = l.accept().await.unwrap().0;
                continue;
            }
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                match s.read_u8().await {
                    Ok(b) => head.push(b),
                    Err(_) => return seen,
                }
            }
            let head = String::from_utf8(head).unwrap();
            let auth = head
                .strip_prefix("CONNECT relay.example:443 HTTP/1.1\r\nHost: relay.example:443\r\n")
                .unwrap();
            let auth = auth.trim_end().strip_prefix("Proxy-Authorization: ");
            seen.push(auth.unwrap_or_default().to_string());
            s.write_all(answer.as_bytes()).await.unwrap();
        }
        seen
    };
    // a client that does not go on must not hang the test
    let task = tokio::spawn(async { timeout(Duration::from_secs(5), run).await.unwrap() });
    (at(&addr, login), task)
}

const OPEN: &str = "HTTP/1.1 200 Connection established\r\nVia: x\r\n\r\nhello";
const BASIC: &str = "HTTP/1.1 407 No\r\nproxy-authenticate: Basic realm=\"a, b\"\r\n\r\n";
const BOTH: &str = "HTTP/1.1 407 No\r\nProxy-Authenticate: Negotiate, ntlm\r\n\
                    Proxy-Authenticate: Basic realm=\"x\"\r\n\r\n";
/// `ntlm::tests::challenge(&[])`, with a page.
const CHALLENGE: &str = "HTTP/1.1 407 No\r\nProxy-Authenticate: NTLM \
    TlRMTVNTUAACAAAAAAAAAAAAAAAFgggAASNFZ4mrze8AAAAAAAAAAAAAAAAwAAAA\r\n\
    Content-Length: 4\r\n\r\npage";

async fn hello(mut s: TcpStream) {
    let mut rest = String::new();
    s.read_to_string(&mut rest).await.unwrap();
    assert_eq!(rest, "hello");
}

#[tokio::test]
async fn tunnels_on_a_2xx_and_keeps_what_follows() {
    let (p, task) = answering(login("u", "p"), &[OPEN]).await;
    hello(p.tunnel(RELAY).await.unwrap()).await;
    assert_eq!(task.await.unwrap(), [""], "no password unless asked");
}

#[tokio::test]
async fn signs_in_with_basic_when_nothing_better_is_offered() {
    let (p, task) = answering(login("u", "p"), &[BASIC, "", OPEN]).await;
    hello(p.tunnel(RELAY).await.unwrap()).await;
    assert_eq!(task.await.unwrap(), ["", "Basic dTpw"]);
}

#[tokio::test]
async fn signs_in_with_ntlm_on_one_connection() {
    assert_eq!(
        Answer::parse(CHALLENGE.as_bytes())
            .unwrap()
            .challenge("NTLM"),
        Some(ntlm::tests::challenge(&[]))
    );
    let who = login("CORP\\u", "p");
    let (p, task) = answering(who, &[BOTH, "", CHALLENGE, OPEN]).await;
    hello(p.tunnel(RELAY).await.unwrap()).await;
    let seen = task.await.unwrap();
    assert_eq!(seen[0], "");
    assert_eq!(
        seen[1],
        format!("NTLM {}", BASE64.encode(ntlm::negotiate()))
    );
    // NTLMSSP, 3
    assert!(seen[2].starts_with("NTLM TlRMTVNTUAADAAAA"), "{}", seen[2]);
}

#[tokio::test]
async fn refused_credentials_are_not_sent_again() {
    let (p, task) = answering(
        login("u", "wrong"),
        &[BOTH, "", CHALLENGE, BOTH, "", BASIC, "", OPEN],
    )
    .await;
    let e = p.tunnel(RELAY).await.unwrap_err().to_string();
    assert!(e.ends_with("refused this user name and password"), "{e}");
    let e = p.tunnel(RELAY).await.unwrap_err().to_string();
    assert!(
        e.ends_with("refused this user name and password a moment ago"),
        "{e}"
    );
    // others are, and so are these later
    let other = at(&p.addr, login("u", "right"));
    hello(other.tunnel(RELAY).await.unwrap()).await;
    let seen = task.await.unwrap();
    assert_eq!(seen.len(), 5);
    assert_eq!(seen[3..], ["", ""]);
}

#[tokio::test]
async fn refused_credentials_are_sent_again_later() {
    let (p, task) = answering(login("u", "p"), &[BASIC, "", OPEN]).await;
    let old = Instant::now().checked_sub(REFUSED_FOR).unwrap();
    REFUSED.lock().push((p.clone(), old));
    hello(p.tunnel(RELAY).await.unwrap()).await;
    task.await.unwrap();
    assert!(!REFUSED.lock().iter().any(|(r, _)| *r == p));
}

#[tokio::test]
async fn gives_up_on_a_sign_in_without_end() {
    let (p, task) = answering(
        login("u", "p"),
        &[BOTH, "", CHALLENGE, CHALLENGE, CHALLENGE, CHALLENGE, OPEN],
    )
    .await;
    assert!(p.tunnel(RELAY).await.is_err());
    assert_eq!(task.await.unwrap().len(), 5);
}

#[tokio::test]
async fn refusals_are_errors() {
    for (login, answers) in [
        (Login::None, &[BASIC][..]),
        (Login::Session, &[BASIC]),
        (login("a", ""), &["HTTP/1.1 407 No\r\n\r\n"]),
        (
            login("a", ""),
            &["HTTP/1.1 407 No\r\nProxy-Authenticate: Digest\r\n\r\n"],
        ),
        (login("a", ""), &["HTTP/1.1 302 Found\r\n\r\n"]),
        (login("a", ""), &["HTTP/1.1 2000 Odd\r\n\r\n"]),
        (login("a", ""), &["HTTP/1.1 99 Odd\r\n\r\n"]),
        (login("a", ""), &["SSH-2.0 200\r\n\r\n"]),
        (login("a", ""), &["HTTP/1.1 200 OK\r\n"]),
        (login("a", ""), &[BASIC, "", "HTTP/1.1 502 No\r\n\r\n"]),
        // a challenge whose page has no length, or ends early
        (
            login("a", ""),
            &[
                BOTH,
                "",
                "HTTP/1.1 407 No\r\nProxy-Authenticate: NTLM AAAA\r\n\r\n",
            ],
        ),
        (
            login("a", ""),
            &[
                BOTH,
                "",
                "HTTP/1.1 407 No\r\nProxy-Authenticate: NTLM AAAA\r\nContent-Length: 9\r\n\r\npage",
            ],
        ),
    ] {
        let (p, _task) = answering(login, answers).await;
        assert!(p.tunnel(RELAY).await.is_err(), "{answers:?}");
        let refused = REFUSED.lock().iter().any(|(r, _)| *r == p);
        assert!(!refused, "not about the credentials: {answers:?}");
    }
    let (p, _task) = answering(Login::None, &["HTTP/1.0 204 No Content\r\n\r\n"]).await;
    assert!(p.tunnel(RELAY).await.is_ok());
}

#[tokio::test]
async fn long_answers_are_refused() {
    async fn ask_for(answer: String) -> Result<TcpStream> {
        let answers = Box::leak(Box::new([&*answer.leak()]));
        let (p, _task) = answering(Login::None, answers).await;
        p.tunnel(RELAY).await
    }
    let head = |len: usize| format!("HTTP/1.1 200 {}\r\n\r\n", "x".repeat(len - 17));
    assert!(ask_for(head(MAX_HEAD)).await.is_ok());
    assert!(ask_for(head(MAX_HEAD + 1)).await.is_err());

    let (mut s, l) = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        (
            TcpStream::connect(l.local_addr().unwrap()).await.unwrap(),
            l,
        )
    };
    let mut peer = l.accept().await.unwrap().0;
    let page = tokio::spawn(async move {
        peer.write_all(&vec![0; MAX_BODY as usize + 1])
            .await
            .unwrap();
        peer
    });
    let answer = |len: u64| {
        Answer::parse(format!("HTTP/1.1 407 No\r\nContent-Length: {len}\r\n\r\n").as_bytes())
            .unwrap()
    };
    assert!(answer(MAX_BODY + 1).skip_body(&mut s).await.is_err());
    answer(MAX_BODY).skip_body(&mut s).await.unwrap();
    s.read_u8().await.unwrap();
    page.await.unwrap();
}
