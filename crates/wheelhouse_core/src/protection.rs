//! Refuses the changes of protected contexts.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use http::{Method, Request};
use jiff::Timestamp;
use kube::client::Body;
use tower::BoxError;

use crate::error::ProtectedRequest;

/// Requests with the method POST that only ask a question.
const QUESTIONS: [&str; 2] = [
    "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
    "/apis/authorization.k8s.io/v1/selfsubjectrulesreviews",
];
/// The parameter of a request that changes nothing.
const DRY_RUN: &str = "dryRun=All";
/// The methods with this parameter. The API server ignores the parameter of a
/// deletion with a body, so a deletion is always a change.
const DRY_RUN_METHODS: [Method; 3] = [Method::POST, Method::PUT, Method::PATCH];

/// The start of the protection of a context that is always protected.
const PAST: i64 = i64::MIN;
/// The start of the protection of a context without a protection.
const NEVER: i64 = i64::MAX;

/// The protection of one context. Every request to the API server passes
/// [`Self::check`], so no function of this crate can miss it.
#[derive(Clone)]
pub(crate) struct Protection {
    context: Arc<str>,
    /// The time from which the crate refuses changes, in milliseconds since 1970.
    start: Arc<AtomicI64>,
}

impl Protection {
    pub fn new(context: &str, is_on: bool) -> Self {
        let this = Self {
            context: context.into(),
            start: Arc::new(AtomicI64::new(PAST)),
        };
        this.set(is_on);
        this
    }

    pub fn is_on(&self) -> bool {
        self.start.load(Ordering::SeqCst) <= Timestamp::now().as_millisecond()
    }

    pub fn set(&self, is_on: bool) {
        self.start
            .store(if is_on { PAST } else { NEVER }, Ordering::SeqCst);
    }

    /// Ends the protection until `end`.
    pub fn allow_until(&self, end: Timestamp) {
        self.start.store(end.as_millisecond(), Ordering::SeqCst);
    }

    /// Refuses a change that does not use the API server, such as a run of `helm`.
    pub fn refuse(&self) -> Result<(), ProtectedRequest> {
        if self.is_on() {
            return Err(ProtectedRequest(self.context.to_string()));
        }
        Ok(())
    }

    /// Passes a request that changes nothing.
    pub fn check(&self, request: Request<Body>) -> Result<Request<Body>, BoxError> {
        let uri = request.uri();
        if is_change(
            request.method(),
            uri.path(),
            uri.query().unwrap_or_default(),
        ) {
            self.refuse()?;
        }
        Ok(request)
    }
}

/// Returns whether a request can change the cluster.
pub(crate) fn is_change(method: &Method, path: &str, query: &str) -> bool {
    if method == Method::GET {
        return opens_shell(path);
    }
    let is_dry_run =
        DRY_RUN_METHODS.contains(method) && query.split('&').any(|parameter| parameter == DRY_RUN);
    let is_question = method == Method::POST && QUESTIONS.contains(&path);
    !is_dry_run && !is_question
}

/// Returns whether a request opens a shell. A shell can change everything that
/// its container can reach.
fn opens_shell(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    // The names of objects have fewer parts in front of them.
    matches!(
        parts[..],
        [.., "namespaces", _, "pods", _, "exec" | "attach"]
    )
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    fn changes(method: Method, uri: &str) -> bool {
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        is_change(&method, path, query)
    }

    #[test]
    fn reading_is_not_a_change() {
        let pods = "/api/v1/namespaces/default/pods";
        assert!(!changes(Method::GET, pods));
        assert!(!changes(
            Method::GET,
            &format!("{pods}/web/log?follow=true")
        ));
        assert!(!changes(Method::GET, &format!("{pods}/web/portforward")));
        assert!(!changes(
            Method::POST,
            "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews"
        ));
        // An object can have the name of a request.
        assert!(!changes(Method::GET, &format!("{pods}/exec")));
    }

    #[test]
    fn every_other_request_is_a_change() {
        let pod = "/api/v1/namespaces/default/pods/web";
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(changes(method.clone(), pod));
            assert!(changes(method.clone(), &format!("{pod}?dryRun=")));
            // A name must not look like the parameter.
            assert!(changes(
                method.clone(),
                &format!("{pod}?fieldManager=dryRun=All")
            ));
        }
        let dry_run = format!("{pod}?force=true&dryRun=All");
        assert!(!changes(Method::PATCH, &dry_run));
        assert!(!changes(Method::POST, &dry_run));
        assert!(changes(Method::DELETE, &dry_run));
        assert!(changes(
            Method::DELETE,
            "/api/v1/namespaces/default/configmaps/selfsubjectaccessreviews"
        ));
        assert!(changes(Method::GET, &format!("{pod}/exec?command=sh")));
        assert!(changes(Method::GET, &format!("{pod}/attach")));
        assert!(changes(Method::POST, &format!("{pod}/eviction")));
    }

    #[test]
    fn the_protection_is_removable() {
        let protection = Protection::new("production", true);
        let shared = protection.clone();
        assert!(protection.refuse().is_err());
        shared.set(false);
        assert!(protection.refuse().is_ok());
    }

    #[test]
    fn the_protection_returns_without_a_call() {
        let protection = Protection::new("production", true);
        let shared = protection.clone();
        shared.allow_until(Timestamp::now() + SignedDuration::from_mins(1));
        assert!(protection.refuse().is_ok());
        shared.allow_until(Timestamp::now() + SignedDuration::from_millis(20));
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert!(protection.refuse().is_err());
        shared.allow_until(Timestamp::now() + SignedDuration::from_mins(1));
        shared.set(true);
        assert!(protection.refuse().is_err());
    }
}
