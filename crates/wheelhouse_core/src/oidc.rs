//! Renews the tokens of the authentication provider `oidc` in a kubeconfig.
//!
//! The kube crate requests the new token, and keeps it only in memory. The app never
//! writes it to the kubeconfig.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use kube::{
    Config,
    client::{ConfigExt as _, middleware::AuthLayer, oidc_errors},
    config::AuthInfo,
};

use crate::{Context, Error, error::ProgramMessage};

/// The name of the provider in a kubeconfig.
pub(crate) const PROVIDER: &str = "oidc";
const ISSUER: &str = "idp-issuer-url";
const CLIENT: &str = "client-id";
const CLIENT_SECRET: &str = "client-secret";
const REFRESH_TOKEN: &str = "refresh-token";

/// The sessions of all users since the start of the app. Some providers accept a refresh
/// token only once, so a second session with the same token would fail.
static SESSIONS: LazyLock<Mutex<HashMap<Key, Arc<AuthLayer>>>> = LazyLock::new(Mutex::default);

/// Identifies a session. The refresh token is the one in the kubeconfig, so the next
/// sign-in of the user starts another session. The type has no debug output, because it
/// contains the token.
#[derive(PartialEq, Eq, Hash)]
struct Key {
    issuer: String,
    client: String,
    refresh_token: String,
}

impl Key {
    /// Returns `None` if the kubeconfig contains no refresh token. Nothing else in it
    /// identifies the user.
    fn of(settings: &HashMap<String, String>) -> Option<Self> {
        let value = |name: &str| settings.get(name).cloned();
        Some(Self {
            issuer: value(ISSUER).unwrap_or_default(),
            client: value(CLIENT).unwrap_or_default(),
            refresh_token: value(REFRESH_TOKEN)?,
        })
    }
}

/// A user with a token of an identity provider.
pub(crate) struct OidcUser {
    context: Context,
}

impl OidcUser {
    /// Returns `None` if the user has another kind of authentication.
    pub fn of(context: &Context, user: &AuthInfo) -> Option<Self> {
        settings(user)?;
        Some(Self {
            context: context.clone(),
        })
    }

    /// Returns the layer that adds the token to each request, and renews it. All
    /// connections of the user share it until the kubeconfig contains another refresh
    /// token.
    pub async fn layer(&self, server: &str) -> Result<Arc<AuthLayer>, Error> {
        let mut config = self.context.read_config().await?;
        let changed = || Error::Context {
            context: self.context.name.clone(),
            message: "the user has another kind of authentication. Select the context again"
                .to_owned(),
        };
        let key = Key::of(settings(&config.auth_info).ok_or_else(changed)?);
        let mut create = || {
            let layer = create_layer(&mut config, server)?.ok_or_else(changed)?;
            Ok(Arc::new(layer))
        };
        let Some(key) = key else {
            return create();
        };
        let mut sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(layer) = sessions.get(&key) {
            return Ok(layer.clone());
        }
        let layer = create()?;
        sessions.insert(key, layer.clone());
        Ok(layer)
    }
}

fn settings(user: &AuthInfo) -> Option<&HashMap<String, String>> {
    let provider = user.auth_provider.as_ref()?;
    (provider.name == PROVIDER).then_some(&provider.config)
}

fn create_layer(config: &mut Config, server: &str) -> Result<Option<AuthLayer>, Error> {
    if let Some(provider) = &mut config.auth_info.auth_provider {
        // The kube crate needs both values in this form. `kubectl` accepts a public
        // client without a secret, and an address with a slash at the end.
        provider.config.entry(CLIENT_SECRET.to_owned()).or_default();
        if let Some(issuer) = provider.config.get_mut(ISSUER) {
            issuer.truncate(issuer.trim_end_matches('/').len());
        }
    }
    config
        .auth_layer()
        .map_err(|error| Error::from_kube(error, server))
}

/// Explains why there is no token. An answer of the provider can contain tokens, so
/// the text contains no part of it.
pub(crate) fn explain(error: &oidc_errors::Error) -> Error {
    use oidc_errors::{Error as Oidc, RefreshError, RefreshInitError};
    let provider = "The identity provider";
    let message = match error {
        Oidc::IdTokenMissing => "The kubeconfig contains no `id-token`".to_owned(),
        Oidc::IdToken(_) => "The `id-token` is not valid".to_owned(),
        Oidc::RefreshInit(RefreshInitError::MissingField(field)) => {
            format!("The token expired, and the kubeconfig contains no `{field}`")
        }
        Oidc::RefreshInit(_) => "The Mac contains no trusted certificates".to_owned(),
        Oidc::Refresh(error) => match error {
            RefreshError::InvalidURI(_) => format!("The `{ISSUER}` is not a valid address"),
            RefreshError::HyperError(error) => return unreachable(error),
            RefreshError::HyperUtilError(error) => return unreachable(error),
            RefreshError::RequestFailed(status) => format!("{provider} answered with {status}"),
            RefreshError::AuthorizationFailure => {
                format!("{provider} rejected the refresh token")
            }
            RefreshError::NoIdTokenReceived => format!("{provider} returned no ID token"),
            _ => format!("{provider} returned an unknown answer"),
        },
    };
    failure(format!(
        "{message}. Sign in again with the program that writes the kubeconfig, and then reconnect"
    ))
}

fn unreachable(error: &(dyn std::error::Error + 'static)) -> Error {
    match Error::from_transport(error, "The identity provider") {
        // The kube crate ignores `idp-certificate-authority`.
        Error::Certificate { message, .. } => failure(format!(
            "macOS does not trust the certificate of the identity provider: {message}. \
             Add its certificate authority to your keychain"
        )),
        error => error,
    }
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
        net::TcpListener,
        path::{Path, PathBuf},
        process::Command,
        sync::{Arc, Mutex},
        thread,
        time::Duration,
    };

    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use rustls::{
        ServerConfig, ServerConnection, StreamOwned,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        Cluster, Control,
        request::Call,
        testing::{FakeServer, Request, environment, log_messages, write_context},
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

    /// Starts an identity provider that accepts each refresh token only once: first
    /// `refresh-1`, then `refresh-2`, and so on. Returns its address and the bodies of
    /// the requests for a token.
    fn start_provider(folder: &Path) -> (String, Arc<Mutex<Vec<String>>>) {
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
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let endpoint = format!("{address}/token");
        let received = bodies.clone();
        thread::spawn(move || {
            let mut count = 0;
            for stream in listener.incoming() {
                let connection = ServerConnection::new(config.clone()).unwrap();
                let stream = StreamOwned::new(connection, stream.unwrap());
                let mut stream = BufReader::new(stream);
                let Some(request) = Request::read(&mut stream) else {
                    continue;
                };
                let (code, answer) = if request.path == "/.well-known/openid-configuration" {
                    (200, json!({"token_endpoint": endpoint}))
                } else {
                    let body = String::from_utf8(request.body).unwrap();
                    let is_next = body.contains(&format!("refresh_token=refresh-{}", count + 1));
                    received.lock().unwrap().push(body);
                    match is_next {
                        true => {
                            count += 1;
                            let refresh_token = format!("refresh-{}", count + 1);
                            // The first successor expires at once.
                            let expiry = if count == 1 { 1 } else { FOREVER };
                            let id_token = token(&count.to_string(), expiry);
                            (
                                200,
                                json!({"id_token": id_token, "refresh_token": refresh_token}),
                            )
                        }
                        false => (400, json!({"error": "invalid_grant hunter2"})),
                    }
                };
                let answer = answer.to_string();
                let _ = write!(
                    stream.get_mut(),
                    "HTTP/1.1 {code} Answer\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{answer}",
                    answer.len()
                );
                stream.get_mut().conn.send_close_notify();
                let _ = stream.get_mut().flush();
            }
        });
        (address, bodies)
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
    fn user(issuer: &str, refresh: &str) -> Value {
        json!({"auth-provider": {"name": "oidc", "config": {
            "client-id": "wheelhouse",
            "id-token": token("old", 1),
            "idp-issuer-url": format!("{issuer}/"),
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

    #[test]
    fn all_connections_share_the_tokens_of_a_user() {
        let Some(folder) = certificates("all_connections_share_the_tokens_of_a_user") else {
            return;
        };
        let (issuer, bodies) = start_provider(&folder);
        let (server, other) = (start_server(), start_server());
        let user = user(&issuer, "refresh-1");
        let cluster = server.connect_as(&user);
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));

        // Another context has the same user, and the first one stays open.
        let another = other.connect_as(&user);
        assert_eq!(read(&another, &other), Ok(token("2", FOREVER)));
        // The user closes both tabs, and opens the first one again.
        drop((cluster, another));
        let cluster = server.connect_as(&user);
        assert_eq!(read(&cluster, &server), Ok(token("2", FOREVER)));
        assert_eq!(bodies.lock().unwrap().len(), 2);
    }

    #[test]
    fn an_expired_token_gets_a_successor() {
        let Some(folder) = certificates("an_expired_token_gets_a_successor") else {
            return;
        };
        log_messages();
        let (issuer, bodies) = start_provider(&folder);
        let server = start_server();
        let user = |refresh: &str| user(&issuer, refresh);
        let read = |cluster: &Cluster| read(cluster, &server);

        // The connection reads the version with the first successor.
        let cluster = server.connect_as(&user("refresh-1"));
        let kubeconfig = server.folder.path().join("kubeconfig.json");
        let before = fs::read_to_string(&kubeconfig).unwrap();
        assert_eq!(read(&cluster), Ok(token("2", FOREVER)));
        assert_eq!(read(&cluster), Ok(token("2", FOREVER)));
        assert_eq!(bodies.lock().unwrap().len(), 2);
        // Another sign-in keeps the token, because the first refresh token is used.
        cluster.reconnect();
        assert_eq!(read(&cluster), Ok(token("2", FOREVER)));
        assert_eq!(bodies.lock().unwrap().len(), 2);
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
        let count = bodies.lock().unwrap().len();
        assert_eq!(read(&cluster), Err(error));
        assert_eq!(bodies.lock().unwrap().len(), count);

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
}
