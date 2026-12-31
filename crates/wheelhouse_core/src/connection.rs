//! Sends requests to one API server.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use http_body_util::BodyExt as _;
use hyper_rustls::HttpsConnector;
use hyper_util::{
    client::legacy::{
        Client as HttpClient,
        connect::{
            Connect, HttpConnector,
            proxy::{SocksV5, Tunnel},
        },
    },
    rt::{TokioExecutor, TokioTimer},
};
use jiff::{Timestamp, fmt::rfc2822};
use k8s_openapi::api::core::v1::Pod;
use kube::{
    Api,
    client::{Body, ConfigExt as _},
};
use rustls::crypto::CryptoProvider;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, sleep, timeout},
};
use tower::{BoxError, ServiceBuilder};
use tower_http::decompression::DecompressionLayer;

use crate::{
    Context, Error, ShellEnvironment,
    control::record_change,
    credentials::{CredentialProgram, Lifetime},
    object::Object,
    oidc::{self, IdToken, Life, OidcUser, Settings},
    protection::Protection,
    request::Call,
    resource::ObjectRef,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The time until an answer starts, and the longest pause within an answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// The system checks a silent connection after this time. A dead connection of a
/// log or of a shell has no other sign.
const KEEPALIVE_TIME: Duration = Duration::from_secs(20);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// The system closes a connection after this number of checks without an answer.
const KEEPALIVE_RETRIES: u32 = 3;
/// The time for which an unused connection stays open.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// The number of repetitions if the API server is busy.
const BUSY_RETRIES: u32 = 3;
/// The pause before the first repetition. Each repetition doubles it.
const BUSY_PAUSE: Duration = Duration::from_millis(500);
/// The longest pause that the API server can request.
const LONGEST_BUSY_PAUSE: Duration = Duration::from_secs(10);
/// The pause after the first failed sign-in. Each failure doubles it. A program
/// can open a browser, so an automatic repetition must be rare.
const SIGN_IN_PAUSE: Duration = Duration::from_secs(5);
const LONGEST_SIGN_IN_PAUSE: Duration = Duration::from_secs(300);

/// A connection to one API server. The connection renews its credentials.
pub(crate) struct Connection {
    context: Context,
    environment: ShellEnvironment,
    /// The address of the API server. It stays the same for the life of the connection.
    server: String,
    pub protection: Protection,
    state: Mutex<State>,
    /// The number of failed sign-ins since the last successful request. A successful sign-in
    /// is not sufficient, because the API server can reject its token.
    failures: AtomicU32,
    /// The number of calls of [`Self::renew`]. A change ends the open streams.
    renewals: watch::Sender<u64>,
}

#[derive(Default)]
struct State {
    /// The number of renewals at the last sign-in.
    renewals: u64,
    /// `None` means that the next request reads the kubeconfig.
    login: Option<Arc<Login>>,
    ready: Option<Ready>,
    failure: Option<Failure>,
    /// The number of attempts to sign in. A renewal does not reset it, because a request of
    /// the previous credentials can still run.
    sign_ins: u64,
}

/// The settings of the kubeconfig for the connection and the user.
struct Login {
    /// The settings without the credentials of the program.
    config: kube::Config,
    program: Option<CredentialProgram>,
    oidc: Option<OidcUser>,
}

impl Login {
    /// Reads the kubeconfig. The settings lead to the server of the context, and keep its
    /// check of the certificate.
    async fn read(context: &Context, environment: &ShellEnvironment) -> Result<Self, Error> {
        let mut config = context.read_config().await?;
        if config.accept_invalid_certs && !context.skips_verification {
            return Err(Error::NotPossible(format!(
                "The kubeconfig turns off the check of the certificate for the context {:?}. \
                 Close the cluster, read the contexts again, and select it again",
                context.name
            )));
        }
        let program = CredentialProgram::take(&mut config.auth_info, environment)?;
        if let Some(provider) = &config.auth_info.auth_provider
            && provider.name != oidc::PROVIDER
        {
            return Err(Error::NotPossible(format!(
                "Kubernetes removed the authentication provider {:?}. Create the context \
                 again with the current tools of your cloud",
                provider.name
            )));
        }
        Ok(Self {
            oidc: OidcUser::take(context, &mut config.auth_info),
            config,
            program,
        })
    }
}

#[derive(Clone)]
struct Ready {
    client: kube::Client,
    /// Identifies the credentials, so that only one request renews them.
    id: u64,
    /// `None` means that the credentials have no known end.
    lifetime: Option<Lifetime>,
    /// Whether a program can return other credentials after a rejection.
    can_repeat: bool,
    /// The settings of a user with a token of an identity provider.
    user: Option<Settings>,
}

impl Ready {
    /// Returns whether the credentials belong to the present user of the kubeconfig. Another
    /// program can write the file at the same time, so an unreadable file changes nothing.
    fn belongs_to(&self, user: Option<&Result<Settings, Error>>) -> bool {
        match user {
            Some(Ok(user)) => self.user.as_ref() == Some(user),
            Some(Err(_)) | None => true,
        }
    }

    /// Returns the credentials until their end if their renewal failed for a short time. The
    /// renewal starts before the end, so the credentials can be valid.
    fn after(present: Option<Self>, error: &Error) -> Result<Self, Error> {
        let present = present.filter(|ready| {
            let lifetime = ready.lifetime;
            lifetime.is_some_and(|lifetime| lifetime.expires_at > Timestamp::now())
        });
        match present {
            Some(ready) if error.is_temporary() => Ok(ready),
            _ => Err(error.clone()),
        }
    }
}

/// The reason for a pause before the next sign-in.
struct Failure {
    error: Error,
    /// The settings of the failed sign-in.
    user: Option<Result<Settings, Error>>,
    until: Instant,
}

impl Connection {
    /// Reads the settings of a context. The function sends no request.
    pub async fn new(
        context: &Context,
        environment: &ShellEnvironment,
        is_protected: bool,
    ) -> Result<Self, Error> {
        let login = Login::read(context, environment).await?;
        Ok(Self {
            context: context.clone(),
            environment: environment.clone(),
            server: login.config.cluster_url.to_string(),
            protection: Protection::new(&context.name, is_protected),
            state: Mutex::new(State {
                login: Some(Arc::new(login)),
                ..State::default()
            }),
            failures: AtomicU32::new(0),
            renewals: watch::Sender::new(0),
        })
    }

    /// Returns the address of the API server.
    pub fn server(&self) -> String {
        self.server.clone()
    }

    /// Forgets all open connections, and lets the streams start again. The next request
    /// reads the kubeconfig. The function also allows an immediate sign-in after a failure.
    pub fn renew(&self) {
        self.renewals.send_modify(|count| *count += 1);
    }

    /// Returns a receiver that reports the calls of [`Self::renew`].
    pub fn renewals(&self) -> watch::Receiver<u64> {
        self.renewals.subscribe()
    }

    /// Returns the settings of the kubeconfig at the last renewal. An error lets the next
    /// request read the kubeconfig again.
    async fn login(&self, state: &mut State) -> Result<Arc<Login>, Error> {
        let renewals = *self.renewals.borrow();
        if state.renewals != renewals {
            *state = State {
                renewals,
                sign_ins: state.sign_ins,
                ..State::default()
            };
            self.failures.store(0, Ordering::Relaxed);
        }
        if let Some(login) = &state.login {
            return Ok(login.clone());
        }
        let login = Arc::new(Login::read(&self.context, &self.environment).await?);
        state.login = Some(login.clone());
        Ok(login)
    }

    async fn ready(&self) -> Result<Ready, Error> {
        // The lock lets parallel requests share one sign-in.
        let mut state = self.state.lock().await;
        let login = self.login(&mut state).await?;
        // The user can sign in as another person at any time.
        let user = match &login.oidc {
            Some(user) => Some(user.settings().await),
            None => None,
        };
        let present = state.ready.clone();
        let present = present.filter(|ready| ready.belongs_to(user.as_ref()));
        if let Some(ready) = &present
            && !ready.lifetime.is_some_and(Lifetime::is_ending)
        {
            return Ok(ready.clone());
        }
        if let Some(failure) = &state.failure {
            if failure.user != user {
                // The user signed in with another program, so the old failure has no meaning.
                self.failures.store(0, Ordering::Relaxed);
            } else if Instant::now() < failure.until {
                return Ready::after(present, &failure.error);
            }
        }
        state.sign_ins += 1;
        match self.sign_in(&login, state.sign_ins, user.clone()).await {
            Ok(ready) => {
                state.ready = Some(ready.clone());
                state.failure = None;
                Ok(ready)
            }
            Err(error) => {
                let count = self.failures.fetch_add(1, Ordering::Relaxed);
                let pause = SIGN_IN_PAUSE * 2_u32.saturating_pow(count);
                state.failure = Some(Failure {
                    error: error.clone(),
                    user,
                    until: Instant::now() + pause.min(LONGEST_SIGN_IN_PAUSE),
                });
                Ready::after(present, &error)
            }
        }
    }

    /// Signs the user in. `user` contains the settings of a user with a token of an identity
    /// provider.
    async fn sign_in(
        &self,
        login: &Login,
        id: u64,
        user: Option<Result<Settings, Error>>,
    ) -> Result<Ready, Error> {
        let mut config = login.config.clone();
        let mut lifetime = None;
        if let Some(program) = &login.program {
            let credentials = program.sign_in().await?;
            lifetime = credentials.lifetime;
            credentials.add_to(&mut config.auth_info);
        }
        let user = user.transpose()?;
        if let Some(user) = &user {
            let token = user.token(Life::Request).await?;
            lifetime = Some(token.lifetime);
            config.auth_info.token = Some(token.text.into());
        }
        Ok(Ready {
            client: build_client(&config, &self.protection)
                .map_err(|error| Error::from_kube(error, &self.server()))?,
            id,
            lifetime,
            can_repeat: login.program.is_some(),
            user,
        })
    }

    /// Returns a token for a program that cannot renew it. `None` means that the program finds
    /// its credentials in the kubeconfig.
    pub async fn program_token(&self, life: Life) -> Result<Option<IdToken>, Error> {
        let login = self.login(&mut *self.state.lock().await).await?;
        match &login.oidc {
            Some(user) => user.settings().await?.token(life).await.map(Some),
            None => Ok(None),
        }
    }

    /// Lets the next request sign in again.
    async fn reject(&self, id: u64) {
        let mut state = self.state.lock().await;
        if state.ready.as_ref().is_some_and(|ready| ready.id == id) {
            state.ready = None;
        }
    }

    /// Sends a request, and returns an answer with a successful status.
    async fn send(&self, call: &Call, is_stream: bool) -> Result<Response<Body>, Error> {
        let mut has_repeated = false;
        let mut repetitions = 0;
        loop {
            let ready = self.ready().await?;
            let request = call.request(is_stream)?;
            if call.is_change() {
                record_change();
            }
            let response = match timeout(ANSWER_TIMEOUT, ready.client.send(request)).await {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => {
                    let has_arrived = Error::has_arrived(&error);
                    let error = Error::from_kube(error, &self.server());
                    return Err(match has_arrived {
                        true => call.doubt(error),
                        false => error,
                    });
                }
                Err(_) => return Err(call.doubt(self.no_answer())),
            };
            let status = response.status();
            if status.is_success() {
                self.failures.store(0, Ordering::Relaxed);
                return Ok(response);
            }
            // The API server did not run a rejected request, so a repetition is safe.
            if status == StatusCode::UNAUTHORIZED {
                self.reject(ready.id).await;
                if ready.can_repeat && !std::mem::replace(&mut has_repeated, true) {
                    continue;
                }
            }
            // A caller of a change must see the answer. For example, 429 is the
            // answer to an eviction that a disruption budget forbids.
            if is_busy(status) && call.method == http::Method::GET && repetitions < BUSY_RETRIES {
                let pause = requested_pause(response.headers())
                    .unwrap_or(BUSY_PAUSE * 2_u32.pow(repetitions))
                    .min(LONGEST_BUSY_PAUSE);
                repetitions += 1;
                sleep(pause).await;
                continue;
            }
            let error = match self.collect(response).await {
                Ok(body) => Error::from_response(status, &body),
                Err(error) => error,
            };
            return Err(match is_undecided(status) {
                true => call.doubt(error),
                false => error,
            });
        }
    }

    /// Reads a complete answer.
    async fn collect(&self, response: Response<Body>) -> Result<Vec<u8>, Error> {
        let mut body = response.into_body();
        let mut content = Vec::new();
        while let Some(frame) = timeout(ANSWER_TIMEOUT, body.frame())
            .await
            .map_err(|_| self.no_answer())?
        {
            let frame = frame.map_err(|error| Error::from_kube(error, &self.server()))?;
            if let Some(data) = frame.data_ref() {
                content.extend_from_slice(data);
            }
        }
        Ok(content)
    }

    /// Sends a request, and returns the complete answer.
    pub async fn bytes(&self, call: &Call) -> Result<Vec<u8>, Error> {
        let response = self.send(call, false).await?;
        let content = self.collect(response).await;
        content.map_err(|error| call.doubt(error))
    }

    /// Sends a request, and reads the answer as JSON.
    pub async fn json<T: DeserializeOwned>(&self, call: &Call) -> Result<T, Error> {
        let content = self.bytes(call).await?;
        // The parser can quote the answer in its error, so the error stays here.
        serde_json::from_slice(&content).map_err(|_| Error::UnknownResponse(call.path().to_owned()))
    }

    /// Sends a request, and reads the answer as a JSON value.
    pub async fn value(&self, call: &Call) -> Result<Value, Error> {
        self.json(call).await
    }

    /// Reads one object.
    pub async fn object(&self, reference: &ObjectRef) -> Result<Object, Error> {
        Object::new(self.value(&Call::get(reference.path())).await?)
    }

    /// Sends a request with an answer that continues.
    pub async fn stream(&self, call: &Call) -> Result<Body, Error> {
        self.send(call, true).await.map(Response::into_body)
    }

    /// Opens a connection to a container. The caller selects the kind.
    pub async fn open<T, F>(
        &self,
        namespace: &str,
        open: impl Fn(Api<Pod>) -> F,
    ) -> Result<T, Error>
    where
        F: Future<Output = kube::Result<T>>,
    {
        let mut has_repeated = false;
        loop {
            let ready = self.ready().await?;
            let pods = Api::namespaced(ready.client, namespace);
            let result = timeout(ANSWER_TIMEOUT, open(pods))
                .await
                .map_err(|_| self.no_answer())?
                .map_err(|error| Error::from_kube(error, &self.server()));
            if let Err(Error::Unauthorized) = result {
                self.reject(ready.id).await;
                if ready.can_repeat && !std::mem::replace(&mut has_repeated, true) {
                    continue;
                }
            }
            if result.is_ok() {
                self.failures.store(0, Ordering::Relaxed);
            }
            return result;
        }
    }

    fn no_answer(&self) -> Error {
        Error::Unreachable {
            server: self.server(),
            message: "the API server does not answer".to_owned(),
        }
    }
}

fn is_busy(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

/// Returns whether the sender of an answer stopped waiting for the API server, which
/// can still run the request.
fn is_undecided(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_GATEWAY | StatusCode::GATEWAY_TIMEOUT
    )
}

/// Returns the pause in the header `Retry-After`, which contains seconds or a time.
pub(crate) fn requested_pause(headers: &HeaderMap) -> Option<Duration> {
    let text = headers.get(header::RETRY_AFTER)?.to_str().ok()?;
    if let Ok(seconds) = text.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let end = rfc2822::parse(text).ok()?.timestamp();
    // A time in the past is no pause.
    end.duration_since(Timestamp::now()).try_into().ok()
}

/// Builds a client. The kube crate can build one, too, but without the checks of
/// silent connections and without the protection.
fn build_client(config: &kube::Config, protection: &Protection) -> kube::Result<kube::Client> {
    set_cryptography();
    let mut connector = HttpConnector::new();
    connector.enforce_http(false);
    connector.set_nodelay(true);
    connector.set_connect_timeout(Some(CONNECT_TIMEOUT));
    connector.set_keepalive(Some(KEEPALIVE_TIME));
    connector.set_keepalive_interval(Some(KEEPALIVE_INTERVAL));
    connector.set_keepalive_retries(Some(KEEPALIVE_RETRIES));

    let Some(proxy) = &config.proxy_url else {
        return finish_client(connector, config, protection);
    };
    match proxy.scheme_str() {
        Some("http") => {
            let mut tunnel = Tunnel::new(proxy.clone(), connector);
            if let Some(credentials) = proxy_credentials(proxy) {
                tunnel = tunnel.with_auth(credentials);
            }
            finish_client(tunnel, config, protection)
        }
        Some("socks5" | "socks5h") => {
            finish_client(SocksV5::new(proxy.clone(), connector), config, protection)
        }
        _ => Err(kube::Error::ProxyProtocolUnsupported {
            proxy_url: Box::new(proxy.clone()),
        }),
    }
}

#[expect(deprecated, reason = "the other implementation needs a C library")]
pub(crate) fn cryptography() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Selects the cryptography of all TLS connections. If the app contains a second
/// implementation, rustls cannot choose one, and ends the process.
fn set_cryptography() {
    if CryptoProvider::get_default().is_none() {
        // An error means that another thread was faster.
        let _ = cryptography().install_default();
    }
}

/// Returns the user name and the password in the address of a proxy.
fn proxy_credentials(proxy: &http::Uri) -> Option<HeaderValue> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let (credentials, _) = proxy.authority()?.as_str().rsplit_once('@')?;
    let decoded: Vec<u8> = percent_encoding::percent_decode_str(credentials).collect();
    let mut value = HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(decoded))).ok()?;
    value.set_sensitive(true);
    Some(value)
}

fn finish_client<C>(
    connector: C,
    config: &kube::Config,
    protection: &Protection,
) -> kube::Result<kube::Client>
where
    HttpsConnector<C>: Connect + Clone + Send + Sync + 'static,
{
    let connector = config.rustls_https_connector_with_connector(connector)?;
    let client = HttpClient::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .pool_idle_timeout(IDLE_TIMEOUT)
        .build::<_, Body>(connector);
    let protection = protection.clone();
    let service = ServiceBuilder::new()
        .filter(move |request| protection.check(request))
        .layer(config.base_uri_layer())
        .layer(DecompressionLayer::new())
        .option_layer(config.auth_layer()?)
        .layer(config.extra_headers_layer()?)
        .map_err(BoxError::from)
        .service(client);
    Ok(kube::Client::new(service, &config.default_namespace))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _, thread};

    use serde_json::json;

    use super::*;
    use crate::{
        Cluster, Control, Query, ResourceType, WatchState,
        engine::Engine,
        testing::{FakeServer, environment, eventually, log_messages, next, write_context},
    };

    /// Connects with a program that returns the tokens `token-1`, `token-2`, and so
    /// on. The file `fail` in the folder of the server lets the program fail.
    fn connect(server: &FakeServer) -> Cluster {
        let folder = server.folder.path();
        let path = folder.join("get-token");
        let script = r#"#!/bin/sh
cd "$(dirname "$0")"
echo run >> runs
if [ -e fail ]; then echo 'session hunter2 has expired' >&2; exit 1; fi
printf '{"status": {"token": "token-%d"}}' "$(wc -l < runs)"
"#;
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        server.connect_as(&json!({"exec": {
            "apiVersion": "client.authentication.k8s.io/v1",
            "command": path,
            "interactiveMode": "Never",
        }}))
    }

    fn runs(server: &FakeServer) -> usize {
        let runs = fs::read_to_string(server.folder.path().join("runs"));
        runs.unwrap_or_default().lines().count()
    }

    fn list(cluster: &Cluster) -> Result<usize, Error> {
        let pods = cluster.objects(
            &ResourceType::pods(),
            &Query::default(),
            &Control::default(),
        )?;
        Ok(pods.len())
    }

    fn unauthorized() -> Value {
        json!({"kind": "Status", "message": "Unauthorized"})
    }

    #[test]
    fn a_rejected_token_leads_to_one_new_sign_in() {
        let server =
            FakeServer::start(
                |request, answer| match request.headers["authorization"].as_str() {
                    "Bearer token-2" => answer.json(200, &json!({"metadata": {}, "items": []})),
                    _ => answer.json(401, &unauthorized()),
                },
            );
        let cluster = connect(&server);
        assert_eq!(runs(&server), 1);
        // Parallel requests share the new token.
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| assert_eq!(list(&cluster), Ok(0)));
            }
        });
        assert_eq!(runs(&server), 2);
        assert_eq!(list(&cluster), Ok(0));
        assert_eq!(runs(&server), 2);
    }

    #[test]
    fn a_user_without_an_access_gets_an_error() {
        let server = FakeServer::start(|_, answer| answer.json(401, &unauthorized()));
        let cluster = connect(&server);
        assert_eq!(list(&cluster), Err(Error::Unauthorized));
        assert_eq!((runs(&server), server.requests().len()), (2, 2));
    }

    #[test]
    fn a_failed_sign_in_waits_for_the_user() {
        log_messages();
        let is_valid = std::sync::Arc::new(AtomicU32::new(1));
        let server = FakeServer::start({
            let is_valid = is_valid.clone();
            move |request, mut answer| match is_valid.load(Ordering::SeqCst) {
                0 => answer.json(401, &unauthorized()),
                _ if request.is_watch() => {
                    answer.start();
                    answer.wait_for_close();
                }
                _ => answer.json(
                    200,
                    &json!({"metadata": {"resourceVersion": "1"}, "items": []}),
                ),
            }
        });
        let cluster = connect(&server);
        let mut updates = cluster.watch_objects(&ResourceType::pods(), &Query::default());
        let mut wait = |check: &dyn Fn(&WatchState) -> bool| {
            while !check(&next(&mut updates).unwrap().state) {}
        };
        wait(&|state| *state == WatchState::Live);

        // The session ends during the watch.
        let fail = server.folder.path().join("fail");
        fs::write(&fail, "").unwrap();
        is_valid.store(0, Ordering::SeqCst);
        cluster.reconnect();
        wait(&|state| {
            matches!(state, WatchState::Interrupted(error @ Error::Authentication { .. })
                if error.to_string().contains("hunter2"))
        });
        // The watch tries again, but the program can open a browser each time.
        assert!(list(&cluster).is_err());
        thread::sleep(Duration::from_secs(2));
        assert_eq!(runs(&server), 2);
        let messages = log_messages();
        assert!(messages.contains("The watch of /api/v1/pods waits"));
        assert!(!messages.contains("hunter2") && !messages.contains("token-"));

        // The user signed in, and asks for another attempt.
        fs::remove_file(&fail).unwrap();
        is_valid.store(1, Ordering::SeqCst);
        cluster.reconnect();
        wait(&|state| *state == WatchState::Live);
        assert_eq!(runs(&server), 3);
    }

    /// Lists the pods, and returns the credentials that the API server received.
    fn received(cluster: &Cluster, server: &FakeServer) -> Result<String, Error> {
        list(cluster)?;
        let request = server.requests().pop().unwrap();
        Ok(request.headers["authorization"].clone())
    }

    fn start_empty_server() -> FakeServer {
        FakeServer::start(|_, answer| answer.json(200, &json!({"metadata": {}, "items": []})))
    }

    #[test]
    fn another_attempt_uses_the_present_kubeconfig() {
        let server = start_empty_server();
        let folder = server.folder.path();
        let write = |user: &Value| write_context(folder, &server.address, user);
        let cluster = server.connect_as(&json!({"token": "first"}));
        write(&json!({"token": "second"}));
        assert_eq!(received(&cluster, &server), Ok("Bearer first".to_owned()));
        cluster.reconnect();
        assert_eq!(received(&cluster, &server), Ok("Bearer second".to_owned()));

        // Another kind of credentials needs no new selection of the context.
        write(&json!({"username": "ada", "password": "hunter2"}));
        cluster.reconnect();
        assert!(received(&cluster, &server).unwrap().starts_with("Basic "));

        // The app does not return to the old credentials during an error of the file.
        fs::write(folder.join("kubeconfig.json"), "{").unwrap();
        cluster.reconnect();
        let count = server.requests().len();
        assert!(list(&cluster).is_err() && list(&cluster).is_err());
        assert_eq!(server.requests().len(), count);
        write(&json!({"token": "third"}));
        assert_eq!(received(&cluster, &server), Ok("Bearer third".to_owned()));
    }

    #[test]
    fn another_attempt_never_leads_to_another_server() {
        let (server, other) = (start_empty_server(), start_empty_server());
        let folder = server.folder.path();
        let user = json!({"token": "first"});
        let cluster = server.connect_as(&user);
        write_context(folder, &other.address, &user);
        cluster.reconnect();
        let count = server.requests().len();
        for _ in 0..2 {
            let error = list(&cluster).unwrap_err();
            assert!(matches!(error, Error::ServerChanged { .. }), "{error:?}");
        }
        assert_eq!(
            (server.requests().len(), other.requests().len()),
            (count, 0)
        );
        write_context(folder, &server.address, &user);
        assert_eq!(list(&cluster), Ok(0));
    }

    #[test]
    fn a_connection_never_loses_the_check_of_the_certificate() {
        let server = start_empty_server();
        let folder = server.folder.path();
        let cluster = server.connect();
        let context = write_context(folder, &server.address, &json!({}));
        let path = folder.join("kubeconfig.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        config["clusters"][0]["cluster"]["insecure-skip-tls-verify"] = true.into();
        fs::write(&path, config.to_string()).unwrap();

        cluster.reconnect();
        let count = server.requests().len();
        let is_refused = |error: &Error| error.to_string().contains("certificate");
        assert!(list(&cluster).is_err_and(|error| is_refused(&error)));
        let environment = environment(folder);
        let result = Cluster::connect(&context, &environment, false, &Control::default());
        assert!(result.is_err_and(|error| is_refused(&error)));
        assert_eq!(server.requests().len(), count);

        // The list of the contexts shows the changed setting.
        let context = context.source.contexts().unwrap().remove(0);
        assert!(context.skips_verification);
        Cluster::connect(&context, &environment, false, &Control::default()).unwrap();
    }

    #[test]
    fn the_pause_grows_until_a_request_succeeds() {
        let accepts = std::sync::Arc::new(AtomicU32::new(0));
        let server = FakeServer::start({
            let accepts = accepts.clone();
            move |_, answer| match accepts.load(Ordering::SeqCst) {
                0 => answer.json(401, &unauthorized()),
                _ => answer.json(200, &json!({"metadata": {}, "items": []})),
            }
        });
        let cluster = connect(&server);
        let fail = server.folder.path().join("fail");
        // Returns the pause after a failed sign-in, and ends it.
        let pause = || {
            let mut state = cluster.engine.connection.state.blocking_lock();
            let failure = state.failure.as_mut().unwrap();
            let now = Instant::now();
            let pause = failure.until - now;
            failure.until = now;
            pause.as_secs_f32().round()
        };
        fs::write(&fail, "").unwrap();
        assert!(matches!(list(&cluster), Err(Error::Authentication { .. })));
        assert_eq!(pause(), 5.);
        // The program returns a token again, but the API server rejects it.
        fs::remove_file(&fail).unwrap();
        assert_eq!(list(&cluster), Err(Error::Unauthorized));
        fs::write(&fail, "").unwrap();
        assert!(matches!(list(&cluster), Err(Error::Authentication { .. })));
        assert_eq!(pause(), 10.);

        fs::remove_file(&fail).unwrap();
        accepts.store(1, Ordering::SeqCst);
        assert_eq!(list(&cluster), Ok(0));
        fs::write(&fail, "").unwrap();
        accepts.store(0, Ordering::SeqCst);
        assert!(matches!(list(&cluster), Err(Error::Authentication { .. })));
        assert_eq!(pause(), 5.);
    }

    #[test]
    fn a_requested_pause_has_two_forms() {
        let pause = |text: &str| {
            let value = HeaderValue::from_str(text).unwrap();
            requested_pause(&HeaderMap::from_iter([(header::RETRY_AFTER, value)]))
        };
        assert_eq!(pause("90"), Some(Duration::from_secs(90)));
        let end = Timestamp::now() + Duration::from_secs(90);
        let end = end.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let rest = pause(&end).unwrap();
        assert!(rest > Duration::from_secs(60) && rest <= Duration::from_secs(90));
        for text in ["Sun, 06 Nov 1994 08:49:37 GMT", "soon", "-1", ""] {
            assert_eq!(pause(text), None, "{text}");
        }
        assert_eq!(requested_pause(&HeaderMap::new()), None);
    }

    #[test]
    fn only_a_question_repeats_for_a_busy_server() {
        let count = AtomicU32::new(0);
        let server = FakeServer::start(move |request, answer| {
            if request.method == "POST" {
                assert_eq!(request.body, br#"{"a":1}"#);
                answer.json(503, &json!({"kind": "Status", "message": "busy"}));
            } else if count.fetch_add(1, Ordering::SeqCst) == 0 {
                answer.json(429, &json!({"kind": "Status", "message": "busy"}));
            } else {
                answer.json(200, &json!({"metadata": {}, "items": []}));
            }
        });
        let cluster = server.connect();
        assert_eq!(list(&cluster), Ok(0));
        let call = Call::post("/api/v1/pods", &json!({"a": 1}));
        let result = cluster.run(&Control::default(), cluster.engine.connection.value(&call));
        assert!(matches!(result, Err(Error::Rejected { code: 503, .. })));
        let posts = server.requests();
        let posts = posts.iter().filter(|request| request.method == "POST");
        assert_eq!(posts.count(), 1);
    }

    #[test]
    fn a_change_without_an_answer_can_be_in_effect() {
        let server = FakeServer::start(|request, mut answer| match request.path.as_str() {
            "/closed" => drop(answer),
            "/half" => {
                answer.start();
                answer.send("{");
            }
            "/late" => answer.json(504, &json!({"kind": "Status", "message": "too late"})),
            _ => answer.json(422, &json!({"kind": "Status", "message": "not valid"})),
        });
        let cluster = server.connect();
        let run = |call: &Call| {
            let work = cluster.engine.connection.value(call);
            cluster.run(&Control::default(), work).unwrap_err()
        };
        let change = |path: &str| Call::post(path, &json!({"a": 1}));
        for path in ["/closed", "/half"] {
            let error = run(&change(path));
            assert!(
                matches!(&error, Error::Unconfirmed(error)
                    if matches!(**error, Error::Unreachable { .. })),
                "{path}: {error:?}"
            );
            // A question changes nothing.
            for question in [Call::get(path), change(path).dry_run(true)] {
                let error = run(&question);
                assert!(matches!(error, Error::Unreachable { .. }), "{error:?}");
            }
        }
        let error = run(&change("/late"));
        assert!(error.to_string().contains("can be in effect"), "{error}");
        assert!(error.to_string().contains("too late"), "{error}");
        // The API server refused this change.
        assert!(matches!(run(&change("/invalid")), Error::Invalid(_)));

        // No server listens at this address, so the change did not start.
        let folder = server.folder.path();
        let context = write_context(folder, "http://127.0.0.1:1", &json!({}));
        let engine = Engine::start(&context, &environment(folder), false).unwrap();
        let error = engine.run(
            &Control::default(),
            engine.connection.value(&change("/closed")),
        );
        assert!(matches!(error, Err(Error::Unreachable { .. })), "{error:?}");
    }

    #[test]
    fn a_canceled_change_can_be_in_effect() {
        let server = FakeServer::start(|_, answer| answer.wait_for_close());
        let cluster = server.connect();
        let cancel_after_start = |call: Call| {
            let control = Control::default();
            let count = server.requests().len();
            thread::scope(|scope| {
                let request =
                    scope.spawn(|| cluster.run(&control, cluster.engine.connection.value(&call)));
                eventually("the request", || {
                    (server.requests().len() > count).then_some(())
                });
                control.cancel();
                request.join().unwrap().unwrap_err()
            })
        };
        let change = Call::delete("/api/v1/pods/a", &json!({}));
        assert_eq!(
            cancel_after_start(change),
            Error::Unconfirmed(Box::new(Error::Canceled))
        );
        let question = Call::post("/api/v1/pods", &json!({})).dry_run(true);
        assert_eq!(cancel_after_start(question), Error::Canceled);
    }

    #[test]
    fn a_canceled_request_closes_its_connection() {
        let server = FakeServer::start(|_, answer| answer.wait_for_close());
        let cluster = server.connect();
        let control = Control::default();
        thread::scope(|scope| {
            let request = scope.spawn(|| {
                cluster.object(
                    &crate::ObjectRef::new(ResourceType::pods(), Some("a"), "b"),
                    &control,
                )
            });
            eventually("the request", || {
                (server.requests().len() == 1).then_some(())
            });
            control.cancel();
            assert_eq!(request.join().unwrap(), Err(Error::Canceled));
        });
    }
}
