//! Requests new tokens from an identity provider.
//!
//! The kube crate renews a token only 10 seconds before its end. The remaining time is too
//! short for `helm`, which cannot renew the token.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::{Request, StatusCode, header};
use http_body_util::BodyExt as _;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use percent_encoding::utf8_percent_encode;
use serde::{Deserialize, de::DeserializeOwned};

use super::{CLIENT, ISSUER, RENEWAL_TIMEOUT, Settings, failure, sign_in_again};
use crate::{
    Error,
    connection::{cryptography, requested_pause},
    request::RESERVED,
};

/// The place of the description of a provider, below its address.
const DISCOVERY: &str = "/.well-known/openid-configuration";
const FORM: &str = "application/x-www-form-urlencoded";
const NAME: &str = "The identity provider";

type HttpClient = Client<HttpsConnector<HttpConnector>, String>;

/// The place of the client and its secret in a request. A provider can refuse one of the
/// two places.
#[derive(Clone, Copy)]
pub(super) enum ClientPlace {
    Header,
    Body,
}

/// The tokens of an answer. The type has no debug output.
#[derive(Deserialize)]
pub(super) struct Tokens {
    pub id_token: Option<String>,
    /// `None` means that the present token stays valid.
    pub refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct Description {
    token_endpoint: String,
}

/// Requests new tokens. `place` is the place that the provider accepted before. The
/// function returns the present one.
pub(super) async fn renew(
    settings: &Settings,
    refresh_token: &str,
    place: Option<ClientPlace>,
) -> Result<(Tokens, ClientPlace), Error> {
    for (name, value) in [(ISSUER, &settings.issuer), (CLIENT, &settings.client)] {
        if value.is_empty() {
            return Err(sign_in_again(format!(
                "The token expired, and the kubeconfig contains no `{name}`"
            )));
        }
    }
    let client = create_client()?;
    let endpoint = {
        let address = format!("{}{DISCOVERY}", settings.issuer);
        let request = Request::get(address).body(String::new());
        let (status, answer) = send(&client, settings, request).await?;
        if !status.is_success() {
            return Err(refused(status));
        }
        read::<Description>(&answer)?.token_endpoint
    };
    let places = match place {
        Some(place) => vec![place],
        None => vec![ClientPlace::Header, ClientPlace::Body],
    };
    for place in places {
        let request = token_request(&endpoint, settings, refresh_token, place);
        let (status, answer) = send(&client, settings, request).await?;
        if status.is_success() {
            return Ok((read(&answer)?, place));
        }
        // The provider refuses a wrong place before it uses the refresh token.
        if !status.is_client_error() {
            return Err(refused(status));
        }
    }
    Err(sign_in_again(format!("{NAME} rejected the refresh token")))
}

/// Creates a client that sends no secret without TLS.
fn create_client() -> Result<HttpClient, Error> {
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_native_roots(cryptography())
        .map_err(|_| failure("The Mac contains no trusted certificates".to_owned()))?
        .https_only()
        .enable_http1()
        .build();
    Ok(Client::builder(TokioExecutor::new()).build(connector))
}

fn token_request(
    endpoint: &str,
    settings: &Settings,
    refresh_token: &str,
    place: ClientPlace,
) -> http::Result<Request<String>> {
    let encode = |value| utf8_percent_encode(value, RESERVED).to_string();
    let (client, secret) = (encode(&settings.client), encode(&settings.client_secret));
    let mut body = format!(
        "grant_type=refresh_token&refresh_token={}",
        encode(refresh_token)
    );
    let mut request = Request::post(endpoint).header(header::CONTENT_TYPE, FORM);
    match place {
        ClientPlace::Header => {
            let credentials = STANDARD.encode(format!("{client}:{secret}"));
            request = request.header(header::AUTHORIZATION, format!("Basic {credentials}"));
        }
        ClientPlace::Body => {
            body.push_str(&format!("&client_id={client}&client_secret={secret}"));
        }
    }
    request.body(body)
}

async fn send(
    client: &HttpClient,
    settings: &Settings,
    request: http::Result<Request<String>>,
) -> Result<(StatusCode, Vec<u8>), Error> {
    let request =
        request.map_err(|_| sign_in_again(format!("The `{ISSUER}` is not a valid address")))?;
    let response = client.request(request).await;
    let response = response.map_err(|error| unreachable(settings, &error))?;
    let status = response.status();
    // Both answers say nothing about the refresh token, so a new sign-in is not necessary.
    let pause = requested_pause(response.headers());
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(Error::ProviderBusy {
            provider: name(settings),
            pause,
        });
    }
    if status.is_server_error() {
        return Err(Error::ProviderFailed {
            provider: name(settings),
            code: status.as_u16(),
            pause,
        });
    }
    let body = response.into_body().collect().await;
    let body = body.map_err(|error| unreachable(settings, &error))?;
    Ok((status, body.to_bytes().to_vec()))
}

/// Reads an answer. It can contain tokens, so the error contains no part of it.
fn read<T: DeserializeOwned>(answer: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(answer)
        .map_err(|_| sign_in_again(format!("{NAME} returned an unknown answer")))
}

fn refused(status: StatusCode) -> Error {
    sign_in_again(format!("{NAME} answered with {status}"))
}

/// Returns the error for a provider that is too slow.
pub(super) fn no_answer(settings: &Settings) -> Error {
    Error::Unreachable {
        server: name(settings),
        message: format!(
            "it does not answer within {} seconds",
            RENEWAL_TIMEOUT.as_secs()
        ),
    }
}

fn name(settings: &Settings) -> String {
    format!("{NAME} {}", settings.issuer)
}

fn unreachable(settings: &Settings, error: &(dyn std::error::Error + 'static)) -> Error {
    match Error::from_transport(error, &name(settings)) {
        // The app ignores `idp-certificate-authority`.
        Error::Certificate { message, .. } => failure(format!(
            "macOS does not trust the certificate of the identity provider: {message}. \
             Add its certificate authority to your keychain"
        )),
        error => error,
    }
}
