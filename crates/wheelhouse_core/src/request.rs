//! Describes requests to the API server.

use http::{Method, Request, header};
use kube::client::Body;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;

use crate::{Error, check::with_dry_run, protection::is_change};

/// The name of this program in the managed fields of the changed objects.
pub(crate) const FIELD_MANAGER: &str = "wheelhouse";
const JSON: &str = "application/json";
/// Characters that need no encoding in a path or in a parameter.
pub(crate) const RESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// The way in which a patch describes a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PatchKind {
    /// The JSON merge patch replaces the values, and removes the fields with null.
    Merge,
    /// The strategic merge patch knows the lists of the built-in types.
    Strategic,
    /// The JSON patch is a list of operations.
    Json,
    /// The server-side apply manages the ownership of the fields.
    Apply,
}

impl PatchKind {
    fn content_type(self) -> &'static str {
        match self {
            Self::Merge => "application/merge-patch+json",
            Self::Strategic => "application/strategic-merge-patch+json",
            Self::Json => "application/json-patch+json",
            // The API server reads JSON as YAML.
            Self::Apply => "application/apply-patch+yaml",
        }
    }
}

/// A request that can run more than once.
#[derive(Clone)]
pub(crate) struct Call {
    pub method: Method,
    path: String,
    query: String,
    accept: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    /// Whether the options of the deletion ask for a dry run.
    is_checked_deletion: bool,
}

impl Call {
    fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query: String::new(),
            accept: JSON,
            content_type: JSON,
            body: Vec::new(),
            is_checked_deletion: false,
        }
    }

    pub fn get(path: impl Into<String>) -> Self {
        Self::new(Method::GET, path)
    }

    pub fn post(path: impl Into<String>, body: &Value) -> Self {
        Self::new(Method::POST, path).body(body)
    }

    pub fn delete(path: impl Into<String>, body: &Value) -> Self {
        Self::new(Method::DELETE, path).body(body)
    }

    /// Asks whether the API server accepts a deletion. The API server ignores the
    /// parameter of a deletion with options, so the options contain the dry run too.
    pub fn check_deletion(path: impl Into<String>, options: &Value) -> Self {
        Self {
            is_checked_deletion: true,
            ..Self::delete(path, &with_dry_run(options)).dry_run(true)
        }
    }

    pub fn patch(path: impl Into<String>, kind: PatchKind, body: &Value) -> Self {
        let mut call = Self::new(Method::PATCH, path).body(body);
        call.content_type = kind.content_type();
        call.query("fieldManager", FIELD_MANAGER)
    }

    fn body(mut self, body: &Value) -> Self {
        self.body = body.to_string().into_bytes();
        self
    }

    /// Adds a parameter.
    pub fn query(mut self, name: &str, value: impl AsRef<str>) -> Self {
        if !self.query.is_empty() {
            self.query.push('&');
        }
        self.query.push_str(name);
        self.query.push('=');
        self.query
            .extend(utf8_percent_encode(value.as_ref(), RESERVED));
        self
    }

    /// Adds a parameter if it has a value.
    pub fn query_if(self, name: &str, value: Option<impl AsRef<str>>) -> Self {
        match value {
            Some(value) => self.query(name, value),
            None => self,
        }
    }

    /// Asks the API server to check the change without storing it.
    pub fn dry_run(self, is_dry_run: bool) -> Self {
        self.query_if("dryRun", is_dry_run.then_some("All"))
    }

    /// Selects another form of the answer.
    pub fn accept(mut self, accept: &'static str) -> Self {
        self.accept = accept;
        self
    }

    /// Returns the path, which names the request in errors.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns whether the request can change the cluster.
    pub fn is_change(&self) -> bool {
        !self.is_checked_deletion && is_change(&self.method, &self.path, &self.query)
    }

    /// Adds to an error that the result of a change is not known.
    pub fn doubt(&self, error: Error) -> Error {
        match self.is_change() {
            true => Error::Unconfirmed(Box::new(error)),
            false => error,
        }
    }

    /// Builds the HTTP request. A stream must arrive without a compression,
    /// because a compressed stream delays its events.
    pub fn request(&self, is_stream: bool) -> Result<Request<Body>, Error> {
        let uri = match self.query.as_str() {
            "" => self.path.clone(),
            query => format!("{}?{query}", self.path),
        };
        let mut request = Request::builder()
            .method(self.method.clone())
            .uri(uri)
            .header(header::ACCEPT, self.accept);
        if !self.body.is_empty() {
            request = request.header(header::CONTENT_TYPE, self.content_type);
        }
        if is_stream {
            request = request.header(header::ACCEPT_ENCODING, "identity");
        }
        request
            .body(Body::from(self.body.clone()))
            .map_err(|_| Error::NotPossible(format!("The path {} is not valid", self.path)))
    }
}

/// Returns a name as a part of a path.
pub(crate) fn encode(name: &str) -> String {
    utf8_percent_encode(name, RESERVED).to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_request_encodes_its_parameters() {
        let request = Call::get("/api/v1/pods")
            .query("labelSelector", "app in (a,b),tier!=db")
            .query_if("continue", None::<&str>)
            .query("limit", "5")
            .request(false)
            .unwrap();
        assert_eq!(
            request.uri(),
            "/api/v1/pods?labelSelector=app%20in%20%28a%2Cb%29%2Ctier%21%3Ddb&limit=5"
        );
        assert_eq!(encode("system:node/a b"), "system%3Anode%2Fa%20b");
    }

    #[test]
    fn the_check_of_a_deletion_changes_nothing() {
        let options = json!({"kind": "DeleteOptions", "preconditions": {"uid": "1"}});
        let check = Call::check_deletion("/api/v1/namespaces/shop/pods/web", &options);
        assert!(!check.is_change());
        let body: Value = serde_json::from_slice(&check.body).unwrap();
        assert_eq!(
            body,
            json!({"kind": "DeleteOptions", "preconditions": {"uid": "1"}, "dryRun": ["All"]})
        );
        assert!(Call::delete("/api/v1/namespaces/shop/pods/web", &options).is_change());
    }

    #[test]
    fn a_patch_names_its_kind_and_its_manager() {
        let request = Call::patch("/api/v1/nodes/a", PatchKind::Strategic, &json!({"a": 1}))
            .dry_run(true)
            .request(false)
            .unwrap();
        assert_eq!(
            request.headers()[header::CONTENT_TYPE],
            "application/strategic-merge-patch+json"
        );
        assert_eq!(
            request.uri().query(),
            Some("fieldManager=wheelhouse&dryRun=All")
        );
    }
}
