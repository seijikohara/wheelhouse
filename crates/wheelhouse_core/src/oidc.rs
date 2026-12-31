//! Renews the tokens of the authentication provider `oidc` in a kubeconfig.
//!
//! The app keeps the new tokens only in memory. It never writes them to the kubeconfig.

mod provider;

use std::{
    collections::HashMap,
    io,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{
    FutureExt as _,
    future::{BoxFuture, Shared},
};
use jiff::{SignedDuration, Timestamp};
use kube::config::AuthInfo;
use serde_json::Value;
use tokio::{
    runtime::{Builder, Runtime},
    time::timeout,
};

use crate::{Context, Error, credentials::Lifetime, error::ProgramMessage};
use provider::{ClientPlace, Tokens};

/// The name of the provider in a kubeconfig.
pub(crate) const PROVIDER: &str = "oidc";
const ISSUER: &str = "idp-issuer-url";
const CLIENT: &str = "client-id";
const CLIENT_SECRET: &str = "client-secret";
const ID_TOKEN: &str = "id-token";
const REFRESH_TOKEN: &str = "refresh-token";

/// The time in which the provider must return new tokens. The limit is separate from the one
/// of the API server, so the error names the correct service.
const RENEWAL_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });

/// The sessions of all users since the start of the app. Some providers accept a refresh
/// token only once, so a second session with the same token would fail.
static SESSIONS: LazyLock<Mutex<HashMap<Key, Arc<Session>>>> = LazyLock::new(Default::default);

/// The thread of all renewals. It outlives the threads of a cluster, because an answer that
/// nobody reads would lose the next refresh token.
static RUNTIME: LazyLock<io::Result<Runtime>> = LazyLock::new(|| {
    Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("wheelhouse-oidc")
        .enable_all()
        .build()
});

/// Identifies a session. The refresh token is the one in the kubeconfig, so the next
/// sign-in of the user starts another session. The type has no debug output, because it
/// contains the token.
#[derive(PartialEq, Eq, Hash)]
struct Key {
    issuer: String,
    client: String,
    refresh_token: String,
}

/// The present tokens of a user.
struct Session {
    state: Mutex<State>,
}

struct State {
    /// `None` means that only the kubeconfig contains a token.
    id_token: Option<IdToken>,
    refresh_token: String,
    /// `None` means that the provider accepted no request yet.
    place: Option<ClientPlace>,
    /// The renewal that did not end yet. All requests wait for the same one.
    renewal: Option<Renewal>,
}

type Renewal = Shared<BoxFuture<'static, Result<IdToken, Error>>>;

/// The time for which a caller needs a token.
#[derive(Clone, Copy)]
pub(crate) enum Life {
    /// The token is sufficient for one request.
    Request,
    /// The token lasts at least for the time.
    AtLeast(SignedDuration),
    /// The provider gives a new token, so its life is as long as possible.
    Longest,
}

/// A token for the API server. The type has no debug output.
#[derive(Clone)]
pub(crate) struct IdToken {
    pub text: String,
    pub lifetime: Lifetime,
}

impl IdToken {
    /// Returns `None` if the text is not a token with an end. The time of the reception is
    /// `None` for a token in the kubeconfig.
    fn parse(text: &str, received_at: Option<Timestamp>) -> Option<Self> {
        let claims = text.split('.').nth(1)?.trim_end_matches('=');
        let claims = URL_SAFE_NO_PAD.decode(claims).ok()?;
        let claims: Value = serde_json::from_slice(&claims).ok()?;
        let end = &claims["exp"];
        // Some providers write the time with a decimal point.
        let end = end
            .as_i64()
            .or_else(|| end.as_f64().map(|end| end as i64))?;
        Some(Self {
            text: text.to_owned(),
            lifetime: Lifetime {
                received_at,
                expires_at: Timestamp::from_second(end).ok()?,
            },
        })
    }

    /// Returns whether the token lasts at least for a time.
    pub fn lasts(&self, time: SignedDuration) -> bool {
        self.lifetime.expires_at > Timestamp::now() + time
    }

    /// Returns whether a caller can use the token without a renewal.
    fn has(&self, life: Life) -> bool {
        match life {
            Life::Request => !self.lifetime.is_ending(),
            Life::AtLeast(time) => self.lasts(time),
            Life::Longest => false,
        }
    }
}

/// The settings of a user in the kubeconfig. The type has no debug output.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Settings {
    issuer: String,
    client: String,
    client_secret: String,
    id_token: Option<String>,
    refresh_token: Option<String>,
}

impl Settings {
    /// Returns `None` if the user has another kind of authentication.
    fn of(user: &AuthInfo) -> Option<Self> {
        let provider = user.auth_provider.as_ref()?;
        if provider.name != PROVIDER {
            return None;
        }
        let value = |name: &str| {
            let value = provider.config.get(name).cloned();
            value.filter(|value| !value.is_empty())
        };
        // `kubectl` accepts a public client without a secret, and an address with a slash
        // at the end.
        let issuer = value(ISSUER).unwrap_or_default();
        Some(Self {
            issuer: issuer.trim_end_matches('/').to_owned(),
            client: value(CLIENT).unwrap_or_default(),
            client_secret: value(CLIENT_SECRET).unwrap_or_default(),
            id_token: value(ID_TOKEN),
            refresh_token: value(REFRESH_TOKEN),
        })
    }

    /// Returns the token in the kubeconfig.
    fn id_token(&self) -> Result<Option<IdToken>, Error> {
        let parse = |text: &String| {
            let token = IdToken::parse(text, None);
            token.ok_or_else(|| sign_in_again(format!("The `{ID_TOKEN}` is not valid")))
        };
        self.id_token.as_ref().map(parse).transpose()
    }

    /// Returns `None` if the kubeconfig contains no refresh token. Nothing else in it
    /// identifies the user.
    fn key(&self) -> Option<Key> {
        Some(Key {
            issuer: self.issuer.clone(),
            client: self.client.clone(),
            refresh_token: self.refresh_token.clone()?,
        })
    }
}

/// A user with a token of an identity provider.
pub(crate) struct OidcUser {
    context: Context,
}

impl OidcUser {
    /// Takes the provider out of the connection settings.
    pub fn take(context: &Context, user: &mut AuthInfo) -> Option<Self> {
        Settings::of(user)?;
        user.auth_provider = None;
        Some(Self {
            context: context.clone(),
        })
    }

    /// Reads the present settings of the user. Another program can write new tokens to the
    /// kubeconfig.
    pub async fn settings(&self) -> Result<Settings, Error> {
        let config = self.context.read_config().await?;
        Settings::of(&config.auth_info).ok_or_else(|| Error::Context {
            context: self.context.name.clone(),
            message: "the user has another kind of authentication. Reconnect to use it".to_owned(),
        })
    }
}

impl Settings {
    /// Returns a token for a time, and renews it before if necessary. The provider decides the
    /// life of a new token, so it can be shorter. For more than one request, a failure of the
    /// renewal returns the present token until its end.
    ///
    /// All connections of the user share the tokens until the kubeconfig contains another
    /// refresh token.
    pub async fn token(&self, life: Life) -> Result<IdToken, Error> {
        let known = self.id_token()?;
        let Some(key) = self.key() else {
            // Nothing can replace the token, so its rest must be sufficient.
            return match known {
                Some(token) if token.lasts(SignedDuration::ZERO) => Ok(token),
                Some(_) => Err(sign_in_again(format!(
                    "The token expired, and the kubeconfig contains no `{REFRESH_TOKEN}`"
                ))),
                None => Err(sign_in_again(format!(
                    "The kubeconfig contains no `{ID_TOKEN}`"
                ))),
            };
        };
        Session::of(key).token(self.clone(), known, life).await
    }
}

impl Session {
    fn of(key: Key) -> Arc<Self> {
        let mut sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
        let refresh_token = key.refresh_token.clone();
        let create = || {
            Arc::new(Self {
                state: Mutex::new(State {
                    id_token: None,
                    refresh_token,
                    place: None,
                    renewal: None,
                }),
            })
        };
        sessions.entry(key).or_insert_with(create).clone()
    }

    /// Returns a token for a time. `known` is the token in the kubeconfig, which another
    /// program can renew. The renewal continues if the caller drops the future.
    async fn token(
        self: Arc<Self>,
        settings: Settings,
        known: Option<IdToken>,
        life: Life,
    ) -> Result<IdToken, Error> {
        let (newest, renewal) = {
            let mut state = self.state();
            // The last one wins if both have the same end.
            let tokens = [known, state.id_token.clone()];
            let newest = tokens
                .into_iter()
                .flatten()
                .max_by_key(|token| token.lifetime.expires_at);
            if let Some(token) = newest.as_ref().filter(|token| token.has(life)) {
                return Ok(token.clone());
            }
            // A renewal with a result here ended without a change of the state.
            let running = state.renewal.take();
            let running = running.filter(|renewal| renewal.peek().is_none());
            let renewal = match running {
                Some(renewal) => renewal,
                None => self.clone().start_renewal(settings, &state)?,
            };
            (newest, state.renewal.insert(renewal).clone())
        };
        let result = renewal.await;
        match (life, newest) {
            (Life::AtLeast(_) | Life::Longest, Some(token))
                if token.lasts(SignedDuration::ZERO) =>
            {
                result.or_else(|error| {
                    log::warn!(
                        "The present token stays in use, because its renewal failed: {error}"
                    );
                    Ok(token)
                })
            }
            _ => result,
        }
    }

    fn start_renewal(self: Arc<Self>, settings: Settings, state: &State) -> Result<Renewal, Error> {
        let (refresh_token, place) = (state.refresh_token.clone(), state.place);
        let runtime = RUNTIME.as_ref();
        let runtime = runtime.map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        let task = runtime.spawn(async move {
            let work = provider::renew(&settings, &refresh_token, place);
            let result = timeout(RENEWAL_TIMEOUT, work).await;
            let result = result.unwrap_or_else(|_| Err(provider::no_answer(&settings)));
            let mut state = self.state();
            state.renewal = None;
            let (tokens, place) = result?;
            state.receive(tokens, place)
        });
        let result = task.map(|result| {
            result.unwrap_or_else(|error| Err(failure(format!("The renewal ended: {error}"))))
        });
        Ok(result.boxed().shared())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// Keeps the new tokens, and returns the one for the API server.
    fn receive(&mut self, tokens: Tokens, place: ClientPlace) -> Result<IdToken, Error> {
        self.place = Some(place);
        // The present refresh token can be used, so the next one is important even if the
        // answer contains no valid token.
        if let Some(token) = tokens.refresh_token {
            self.refresh_token = token;
        }
        let token = tokens.id_token.ok_or_else(|| {
            sign_in_again("The identity provider returned no ID token".to_owned())
        })?;
        let token = IdToken::parse(&token, Some(Timestamp::now())).ok_or_else(|| {
            sign_in_again("The identity provider returned an ID token that is not valid".to_owned())
        })?;
        self.id_token = Some(token.clone());
        Ok(token)
    }
}

/// Explains why there is no token, and tells how to get one.
fn sign_in_again(problem: String) -> Error {
    failure(format!(
        "{problem}. Sign in again with the program that writes the kubeconfig, and then reconnect"
    ))
}

fn failure(message: String) -> Error {
    Error::Authentication {
        program: PROVIDER.to_owned(),
        message: ProgramMessage(message),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        io::{BufReader, Write as _},
        mem,
        net::TcpListener,
        path::{Path, PathBuf},
        process::Command,
        thread,
    };

    use rustls::{
        ServerConfig, ServerConnection, StreamOwned,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    };
    use serde_json::json;

    use super::*;
    use crate::{
        Cluster, Control, Namespaces,
        credentials::FIRST_USE,
        engine::Engine,
        helm,
        request::Call,
        testing::{FakeServer, Request, environment, eventually, log_messages, write_context},
    };

    /// The folder with the certificates. A test sets the variable in its own copy.
    const FOLDER: &str = "WHEELHOUSE_TEST_OIDC";
    const FOREVER: i64 = i32::MAX as i64;
    /// The settings of `openssl` for a certificate authority and for a server.
    const CERTIFICATES: &str = "[req]\ndistinguished_name=name\n[name]\n\
        [authority]\nbasicConstraints=critical,CA:TRUE\n\
        [server]\nsubjectAltName=IP:127.0.0.1\n";

    /// Creates `authority.pem`, `server.pem`, and `server.key`.
    fn create_certificates(folder: &Path) {
        fs::write(folder.join("settings"), CERTIFICATES).unwrap();
        for command in [
            "req -x509 -newkey rsa:2048 -nodes -config settings -extensions authority \
             -subj /CN=authority -days 2 -keyout authority.key -out authority.pem",
            "req -newkey rsa:2048 -nodes -config settings -subj /CN=server \
             -keyout server.key -out request.pem",
            "x509 -req -in request.pem -CA authority.pem -CAkey authority.key -set_serial 2 \
             -extfile settings -extensions server -days 2 -out server.pem",
        ] {
            let output = Command::new("/usr/bin/openssl")
                .args(command.split_whitespace())
                .current_dir(folder)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
    }

    /// Returns a token that expires at a time in seconds.
    fn token(name: &str, expiry: i64) -> String {
        let claims = json!({"exp": expiry, "name": name}).to_string();
        format!("header.{}.signature", URL_SAFE_NO_PAD.encode(claims))
    }

    /// An identity provider that accepts each refresh token only once: first `refresh-1`,
    /// then `refresh-2`, and so on.
    struct Provider {
        address: String,
        /// The bodies of the requests for a token.
        bodies: Arc<Mutex<Vec<String>>>,
        /// The time between a request for a token and its answer.
        delay: Arc<Mutex<Duration>>,
        /// The time in seconds when the next token expires. The later ones never expire.
        next_expiry: Arc<Mutex<i64>>,
        /// The status and the header `Retry-After` of the answers that contain no token.
        failure: Arc<Mutex<Option<(u16, &'static str)>>>,
    }

    impl Provider {
        /// Returns the number of the requests for a token.
        fn requests(&self) -> usize {
            self.bodies.lock().unwrap().len()
        }
    }

    /// Starts a provider. Its first token expires at a time in seconds, and the others
    /// never expire.
    fn start_provider(folder: &Path, first_expiry: i64) -> Provider {
        #[expect(deprecated, reason = "the other implementation needs a C library")]
        let provider = rustls::crypto::ring::default_provider();
        let certificate = CertificateDer::from_pem_file(folder.join("server.pem")).unwrap();
        let key = PrivateKeyDer::from_pem_file(folder.join("server.key")).unwrap();
        let config = ServerConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("https://{}", listener.local_addr().unwrap());
        let (bodies, delay) = (Arc::<Mutex<_>>::default(), Arc::<Mutex<_>>::default());
        let next_expiry = Arc::new(Mutex::new(first_expiry));
        let failure = Arc::<Mutex<_>>::default();
        let endpoint = format!("{address}/token");
        let provider = Provider {
            address,
            bodies: Arc::clone(&bodies),
            delay: Arc::clone(&delay),
            next_expiry: Arc::clone(&next_expiry),
            failure: Arc::clone(&failure),
        };
        thread::spawn(move || {
            let mut count = 0;
            for stream in listener.incoming() {
                let connection = ServerConnection::new(config.clone()).unwrap();
                let stream = StreamOwned::new(connection, stream.unwrap());
                let mut stream = BufReader::new(stream);
                let Some(request) = Request::read(&mut stream) else {
                    continue;
                };
                let mut pause = "0";
                let (code, answer) = if request.path == "/.well-known/openid-configuration" {
                    (200, json!({"token_endpoint": endpoint}))
                } else {
                    let body = String::from_utf8(request.body).unwrap();
                    let is_next = body.contains(&format!("refresh_token=refresh-{}", count + 1));
                    bodies.lock().unwrap().push(body);
                    let delay = *delay.lock().unwrap();
                    thread::sleep(delay);
                    let failure = *failure.lock().unwrap();
                    match (failure, is_next) {
                        (Some((code, requested)), _) => {
                            pause = requested;
                            (code, json!({}))
                        }
                        (None, true) => {
                            count += 1;
                            let refresh_token = format!("refresh-{}", count + 1);
                            let expiry = mem::replace(&mut *next_expiry.lock().unwrap(), FOREVER);
                            let id_token = token(&count.to_string(), expiry);
                            (
                                200,
                                json!({"id_token": id_token, "refresh_token": refresh_token}),
                            )
                        }
                        (None, false) => (400, json!({"error": "invalid_grant hunter2"})),
                    }
                };
                let answer = answer.to_string();
                let _ = write!(
                    stream.get_mut(),
                    "HTTP/1.1 {code} Answer\r\nContent-Length: {}\r\n\
                     Retry-After: {pause}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                stream.get_mut().conn.send_close_notify();
                let _ = stream.get_mut().flush();
            }
        });
        provider
    }

    /// Runs a test in a copy of the process with `SSL_CERT_FILE`. The app then trusts the
    /// invented authority, and reads nothing from the keychain of the user. Returns the
    /// folder with the certificates only in the copy.
    fn certificates(test: &str) -> Option<PathBuf> {
        if let Some(folder) = env::var_os(FOLDER) {
            return Some(folder.into());
        }
        let folder = tempfile::tempdir().unwrap();
        create_certificates(folder.path());
        let output = Command::new(env::current_exe().unwrap())
            .args([&format!("oidc::tests::{test}"), "--exact", "--nocapture"])
            .env(FOLDER, folder.path())
            .env("SSL_CERT_FILE", folder.path().join("authority.pem"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        None
    }

    /// Returns a user in a kubeconfig whose token expired.
    fn user(provider: &Provider, refresh: &str) -> Value {
        json!({"auth-provider": {"name": "oidc", "config": {
            "client-id": "wheelhouse",
            "id-token": token("old", 1),
            "idp-issuer-url": format!("{}/", provider.address),
            "refresh-token": refresh,
        }}})
    }

    fn start_server() -> FakeServer {
        FakeServer::start(|_, answer| answer.json(200, &json!({"items": []})))
    }

    /// Sends a request, and returns the token that the API server received.
    fn read(cluster: &Cluster, server: &FakeServer) -> Result<String, Error> {
        let call = Call::get("/api/v1/pods");
        let work = cluster.engine.connection.value(&call);
        cluster.run::<Value>(&Control::default(), work).map(|_| {
            let request = server.requests().pop().unwrap();
            let value = request.headers["authorization"].clone();
            value.strip_prefix("Bearer ").unwrap().to_owned()
        })
    }

    /// Waits until the app uses a new token only before its end.
    fn wait_for_first_use() {
        thread::sleep(FIRST_USE.unsigned_abs() + Duration::from_millis(100));
    }

    #[test]
    fn all_connections_share_the_tokens_of_a_user() {
        let Some(folder) = certificates("all_connections_share_the_tokens_of_a_user") else {
            return;
        };
        let provider = start_provider(&folder, 1);
        let (server, other) = (start_server(), start_server());
        let user = user(&provider, "refresh-1");
        let cluster = server.connect_as(&user);
        wait_for_first_use();
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));

        // Another context has the same user, and the first one stays open.
        let another = other.connect_as(&user);
        assert_eq!(read(&another, &other), Ok(token("2", FOREVER)));
        // The user closes both tabs, and opens the first one again.
        drop((cluster, another));
        let cluster = server.connect_as(&user);
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));
        assert_eq!(provider.requests(), 2);
    }

    #[test]
    fn a_token_for_a_short_time_serves_several_requests() {
        let Some(folder) = certificates("a_token_for_a_short_time_serves_several_requests") else {
            return;
        };
        // The time is shorter than the margin of a usual token.
        let soon = Timestamp::now().as_second() + 45;
        let provider = start_provider(&folder, soon);
        let (server, other) = (start_server(), start_server());
        let user = user(&provider, "refresh-1");
        let (cluster, another) = (server.connect_as(&user), other.connect_as(&user));
        for _ in 0..3 {
            assert_eq!(read(&cluster, &server), Ok(token("1", soon)));
            assert_eq!(read(&another, &other), Ok(token("1", soon)));
        }
        assert_eq!(provider.requests(), 1);
    }

    #[test]
    fn a_new_token_is_valid_although_the_clock_is_ahead() {
        let Some(folder) = certificates("a_new_token_is_valid_although_the_clock_is_ahead") else {
            return;
        };
        // The token expired one minute ago for the clock of the Mac.
        let past = Timestamp::now().as_second() - 60;
        let provider = start_provider(&folder, past);
        let (server, other) = (start_server(), start_server());
        let user = user(&provider, "refresh-1");
        let (cluster, another) = (server.connect_as(&user), other.connect_as(&user));
        assert_eq!(read(&cluster, &server), Ok(token("1", past)));
        assert_eq!(read(&another, &other), Ok(token("1", past)));
        assert_eq!(provider.requests(), 1);
        wait_for_first_use();
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));
    }

    #[test]
    fn parallel_requests_share_one_renewal() {
        let Some(folder) = certificates("parallel_requests_share_one_renewal") else {
            return;
        };
        let provider = start_provider(&folder, FOREVER);
        let servers = [start_server(), start_server()];
        let user = user(&provider, "refresh-1");
        let engines = servers.each_ref().map(|server| {
            let folder = server.folder.path();
            let context = write_context(folder, &server.address, &user);
            Engine::start(&context, &environment(folder), false).unwrap()
        });
        // The renewal still runs when the last request starts.
        *provider.delay.lock().unwrap() = Duration::from_millis(500);
        thread::scope(|scope| {
            for index in 0..8 {
                let engine = &engines[index % 2];
                scope.spawn(move || {
                    let call = Call::get("/api/v1/pods");
                    let work = engine.connection.value(&call);
                    engine.run(&Control::default(), work).unwrap();
                });
            }
        });
        assert_eq!(provider.requests(), 1);
        for request in servers.iter().flat_map(FakeServer::requests) {
            let expected = format!("Bearer {}", token("1", FOREVER));
            assert_eq!(request.headers["authorization"], expected);
        }
    }

    #[test]
    fn an_expired_token_gets_a_successor() {
        let Some(folder) = certificates("an_expired_token_gets_a_successor") else {
            return;
        };
        log_messages();
        let provider = start_provider(&folder, 1);
        let server = start_server();
        let user = |refresh: &str| user(&provider, refresh);
        let read = |cluster: &Cluster| read(cluster, &server);

        // The connection reads the version with the first successor.
        let cluster = server.connect_as(&user("refresh-1"));
        wait_for_first_use();
        let kubeconfig = server.folder.path().join("kubeconfig.json");
        let before = fs::read_to_string(&kubeconfig).unwrap();
        assert_eq!(read(&cluster), Ok(token("2", FOREVER)));
        assert_eq!(read(&cluster), Ok(token("2", FOREVER)));
        assert_eq!(provider.requests(), 2);
        // Another sign-in keeps the token, because the first refresh token is used.
        cluster.reconnect();
        assert_eq!(read(&cluster), Ok(token("2", FOREVER)));
        assert_eq!(provider.requests(), 2);
        assert_eq!(fs::read_to_string(&kubeconfig).unwrap(), before);

        // The kubeconfig contains the tokens of a new sign-in.
        let context = write_context(server.folder.path(), &server.address, &user("refresh-3"));
        cluster.reconnect();
        assert_eq!(read(&cluster), Ok(token("3", FOREVER)));

        // A used token fails, so the app does not send the change. The next request does
        // not ask the provider again.
        write_context(server.folder.path(), &server.address, &user("refresh-2"));
        cluster.reconnect();
        let change = Call::post("/api/v1/pods", &json!({}));
        let change = cluster.engine.connection.value(&change);
        let error = cluster.run(&Control::default(), change).unwrap_err();
        assert!(matches!(error, Error::Authentication { .. }), "{error:?}");
        assert!(
            error.to_string().contains("rejected the refresh token"),
            "{error}"
        );
        let count = provider.requests();
        assert_eq!(read(&cluster), Err(error));
        assert_eq!(provider.requests(), count);

        // The kubeconfig contains no refresh token.
        let mut config = user("refresh-4");
        config["auth-provider"]["config"]
            .as_object_mut()
            .unwrap()
            .remove("refresh-token");
        write_context(server.folder.path(), &server.address, &config);
        let result = Cluster::connect(
            &context,
            &environment(server.folder.path()),
            false,
            &Control::default(),
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("contains no `refresh-token`"), "{error}");
        thread::sleep(Duration::from_millis(100));
        let messages = log_messages();
        for secret in ["hunter2", "refresh-1", "refresh-2", ".signature"] {
            assert!(!messages.contains(secret), "{secret}");
        }
    }

    /// Starts a server with a release. `helm` always fails, and records its token and its
    /// arguments.
    fn start_server_with_helm() -> FakeServer {
        let server = helm::tests::server(&[]);
        helm::tests::write_program(
            &server,
            "cd \"$(dirname \"$0\")\"\n\
             printf '%s' \"${HELM_KUBETOKEN-unset}\" > token\n\
             printf '%s' \"$*\" > arguments\n\
             echo \"token $HELM_KUBETOKEN\" >&2\nexit 1",
        );
        server
    }

    /// Returns what the last run of `helm` recorded.
    fn recorded(server: &FakeServer, name: &str) -> Option<String> {
        fs::read_to_string(server.folder.path().join(name)).ok()
    }

    fn uninstall(cluster: &Cluster, accepted_end: Option<Timestamp>) -> Error {
        let control = Control::default();
        let releases = cluster.releases(&Namespaces::All, &control).unwrap();
        let release = &releases.releases[0];
        let result = cluster.uninstall_release(release, accepted_end, &control);
        result.unwrap_err()
    }

    #[test]
    fn each_change_by_helm_gets_a_new_token() {
        let Some(folder) = certificates("each_change_by_helm_gets_a_new_token") else {
            return;
        };
        // The first token is sufficient for a change that starts now.
        let later = Timestamp::now().as_second() + 3600;
        let provider = start_provider(&folder, later);
        let server = start_server_with_helm();
        log_messages();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        assert_eq!(read(&cluster, &server), Ok(token("1", later)));
        // The program shows the token in its message, which must not reach the user.
        let message = uninstall(&cluster, None).to_string();
        assert_eq!(recorded(&server, "token"), Some(token("2", FOREVER)));
        for text in [
            message,
            recorded(&server, "arguments").unwrap(),
            log_messages(),
        ] {
            assert!(!text.contains(".signature"), "{text}");
        }
        uninstall(&cluster, None);
        assert_eq!(recorded(&server, "token"), Some(token("3", FOREVER)));
        // The connection uses the same session.
        assert_eq!(provider.requests(), 3);

        // Another user needs no variable.
        let cluster = server.connect_as(&json!({"token": "hunter2"}));
        uninstall(&cluster, None);
        assert_eq!(recorded(&server, "token").as_deref(), Some("unset"));
    }

    #[test]
    fn helm_uses_the_present_token_if_the_renewal_fails() {
        let Some(folder) = certificates("helm_uses_the_present_token_if_the_renewal_fails") else {
            return;
        };
        let later = Timestamp::now().as_second() + 3600;
        let provider = start_provider(&folder, later);
        let server = start_server_with_helm();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        *provider.failure.lock().unwrap() = Some((500, "0"));
        let error = uninstall(&cluster, None);
        assert!(matches!(error, Error::Command { .. }), "{error:?}");
        assert_eq!(recorded(&server, "token"), Some(token("1", later)));
        assert_eq!(provider.requests(), 2);

        // Without the rest of a token, the failure of the renewal is the reason.
        *provider.failure.lock().unwrap() = None;
        *provider.next_expiry.lock().unwrap() = 1;
        assert_eq!(
            uninstall(&cluster, None),
            Error::SignInEnds(Timestamp::from_second(1).unwrap())
        );
        *provider.failure.lock().unwrap() = Some((500, "0"));
        let error = uninstall(&cluster, None);
        assert!(error.is_temporary(), "{error:?}");
    }

    #[test]
    fn the_user_must_accept_the_near_end_of_the_sign_in() {
        let Some(folder) = certificates("the_user_must_accept_the_near_end_of_the_sign_in") else {
            return;
        };
        let provider = start_provider(&folder, FOREVER);
        let server = start_server_with_helm();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        let end = |minutes: i64| Timestamp::now().as_second() + 60 * minutes;
        let time = |end: i64| Timestamp::from_second(end).unwrap();
        let first = end(14);
        *provider.next_expiry.lock().unwrap() = first;
        assert_eq!(uninstall(&cluster, None), Error::SignInEnds(time(first)));
        assert_eq!(recorded(&server, "token"), None, "helm ran");
        // The provider gives a later end for the next attempt.
        let error = uninstall(&cluster, Some(time(first)));
        assert!(matches!(error, Error::Command { .. }), "{error:?}");
        assert_eq!(recorded(&server, "token"), Some(token("3", FOREVER)));

        // The accepted end stays the same if the next renewal fails.
        let second = end(10);
        *provider.next_expiry.lock().unwrap() = second;
        assert_eq!(uninstall(&cluster, None), Error::SignInEnds(time(second)));
        *provider.failure.lock().unwrap() = Some((500, "0"));
        let error = uninstall(&cluster, Some(time(second)));
        assert!(matches!(error, Error::Command { .. }), "{error:?}");
        assert_eq!(recorded(&server, "token"), Some(token("4", second)));

        // The user did not see an earlier end.
        *provider.failure.lock().unwrap() = None;
        let third = end(5);
        *provider.next_expiry.lock().unwrap() = third;
        let error = uninstall(&cluster, Some(time(second)));
        assert_eq!(error, Error::SignInEnds(time(third)));
        assert_eq!(recorded(&server, "token"), Some(token("4", second)));
    }

    #[test]
    fn a_canceled_request_keeps_the_new_tokens() {
        let Some(folder) = certificates("a_canceled_request_keeps_the_new_tokens") else {
            return;
        };
        let provider = start_provider(&folder, 1);
        let server = start_server();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        wait_for_first_use();
        *provider.delay.lock().unwrap() = Duration::from_millis(500);
        let (control, call) = (Control::default(), Call::get("/api/v1/pods"));
        thread::scope(|scope| {
            let work = cluster.engine.connection.value(&call);
            let request = scope.spawn(|| cluster.run(&control, work));
            eventually("the renewal", || (provider.requests() == 2).then_some(()));
            control.cancel();
            assert_eq!(request.join().unwrap(), Err(Error::Canceled));
        });
        // The provider does not accept the second refresh token again.
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));
        assert_eq!(provider.requests(), 2);
    }

    #[test]
    fn a_silent_provider_is_not_a_silent_cluster() {
        let Some(folder) = certificates("a_silent_provider_is_not_a_silent_cluster") else {
            return;
        };
        let provider = start_provider(&folder, 1);
        let server = start_server();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        wait_for_first_use();
        *provider.delay.lock().unwrap() = Duration::from_secs(3600);
        let change = Call::post("/api/v1/pods", &json!({}));
        let change = cluster.engine.connection.value(&change);
        let error = cluster.run(&Control::default(), change).unwrap_err();
        // The app did not send the change, so its result is known.
        let Error::Unreachable {
            server: name,
            message,
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(*name, format!("The identity provider {}", provider.address));
        assert!(message.contains("does not answer within"), "{message}");
        assert_eq!(server.requests().len(), 0);
        // The next request does not wait for the provider again.
        assert_eq!(read(&cluster, &server), Err(error));
        assert_eq!(provider.requests(), 2);
    }

    #[test]
    fn a_busy_provider_needs_no_new_sign_in() {
        let Some(folder) = certificates("a_busy_provider_needs_no_new_sign_in") else {
            return;
        };
        let provider = start_provider(&folder, FOREVER);
        let server = start_server();
        let user = user(&provider, "refresh-1");
        let folder = server.folder.path();
        let context = write_context(folder, &server.address, &user);
        let connect = || {
            let (environment, control) = (environment(folder), Control::default());
            Cluster::connect(&context, &environment, false, &control)
        };
        let answers = [
            (429, "90", "is busy. Wait for 90 seconds"),
            (429, "", "is busy. Wait for some time"),
            (
                500,
                "",
                "answered with the HTTP status 500. Wait for some time",
            ),
            (
                503,
                "90",
                "answered with the HTTP status 503. Wait for 90 seconds",
            ),
        ];
        for (code, pause, text) in answers {
            *provider.failure.lock().unwrap() = Some((code, pause));
            let error = connect().unwrap_err();
            let name = format!("The identity provider {}", provider.address);
            assert_eq!(error.to_string(), format!("{name} {text}, and try again"));
            assert!(error.is_temporary());
        }
        // The app does not ask a busy provider in another way.
        assert_eq!(provider.requests(), answers.len());
        // The refresh token stays valid.
        *provider.failure.lock().unwrap() = None;
        assert_eq!(read(&connect().unwrap(), &server), Ok(token("1", FOREVER)));
    }

    #[test]
    fn a_failed_provider_does_not_end_the_present_token() {
        let Some(folder) = certificates("a_failed_provider_does_not_end_the_present_token") else {
            return;
        };
        let provider = start_provider(&folder, FOREVER);
        *provider.failure.lock().unwrap() = Some((503, "90"));
        let server = start_server();
        // The app renews the token of a kubeconfig 60 seconds before its end.
        let renewal = Timestamp::now().as_second() + 5;
        let present = token("present", renewal + 60);
        let mut user = user(&provider, "refresh-1");
        user["auth-provider"]["config"]["id-token"] = json!(present);
        let cluster = server.connect_as(&user);
        eventually("the time of the renewal", || {
            (Timestamp::now().as_second() >= renewal).then_some(())
        });
        // The second request does not ask the provider again.
        for _ in 0..2 {
            assert_eq!(read(&cluster, &server).as_ref(), Ok(&present));
            assert_eq!(provider.requests(), 1);
        }

        // The rest of the token does not belong to another user.
        user["auth-provider"]["config"]["id-token"] = json!(token("other", 1));
        user["auth-provider"]["config"]["refresh-token"] = json!("refresh-other");
        write_context(server.folder.path(), &server.address, &user);
        let error = read(&cluster, &server).unwrap_err();
        assert!(error.is_temporary(), "{error:?}");
        assert_eq!(read(&cluster, &server), Err(error));
        assert_eq!(provider.requests(), 2);
    }

    #[test]
    fn the_next_request_belongs_to_the_user_in_the_kubeconfig() {
        let Some(folder) = certificates("the_next_request_belongs_to_the_user_in_the_kubeconfig")
        else {
            return;
        };
        let provider = start_provider(&folder, FOREVER);
        let server = start_server();
        let user = |name: &str| {
            let mut user = user(&provider, &format!("refresh-{name}"));
            user["auth-provider"]["config"]["id-token"] = json!(token(name, FOREVER));
            user
        };
        let cluster = server.connect_as(&user("alice"));
        assert_eq!(read(&cluster, &server), Ok(token("alice", FOREVER)));
        write_context(server.folder.path(), &server.address, &user("bob"));
        assert_eq!(read(&cluster, &server), Ok(token("bob", FOREVER)));
        // Another program writes the file at the moment.
        let kubeconfig = server.folder.path().join("kubeconfig.json");
        fs::write(&kubeconfig, "{").unwrap();
        assert_eq!(read(&cluster, &server), Ok(token("bob", FOREVER)));
        assert_eq!(provider.requests(), 0);
    }

    #[test]
    fn a_review_uses_the_present_token_if_the_renewal_fails() {
        let Some(folder) = certificates("a_review_uses_the_present_token_if_the_renewal_fails")
        else {
            return;
        };
        let end = Timestamp::now().as_second() + 240;
        let provider = start_provider(&folder, end);
        let server = start_server();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        let renew = || {
            let life = Life::AtLeast(SignedDuration::from_mins(5));
            let connection = &cluster.engine.connection;
            let work = connection.program_token(life);
            cluster.run(&Control::default(), work)
        };
        *provider.failure.lock().unwrap() = Some((503, "90"));
        let present = renew().unwrap().unwrap();
        assert_eq!(present.text, token("1", end));
        *provider.failure.lock().unwrap() = None;
        assert_eq!(renew().unwrap().unwrap().text, token("2", FOREVER));
        assert_eq!(provider.requests(), 3);
    }

    #[test]
    fn a_new_kubeconfig_ends_the_pause_after_a_failure() {
        let Some(folder) = certificates("a_new_kubeconfig_ends_the_pause_after_a_failure") else {
            return;
        };
        let provider = start_provider(&folder, 1);
        let server = start_server();
        let cluster = server.connect_as(&user(&provider, "refresh-1"));
        write_context(
            server.folder.path(),
            &server.address,
            &user(&provider, "used"),
        );
        cluster.reconnect();
        let error = read(&cluster, &server).unwrap_err();
        assert!(matches!(error, Error::Authentication { .. }), "{error:?}");
        let count = provider.requests();
        assert_eq!(read(&cluster, &server), Err(error));
        assert_eq!(provider.requests(), count);

        // The user signed in with another program.
        write_context(
            server.folder.path(),
            &server.address,
            &user(&provider, "refresh-2"),
        );
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));
    }
}
