//! Invented clusters for the tests and the pictures.
//!
//! No function reads a kubeconfig file, starts a program, or uses the network.

mod builders;
mod changes;
mod cluster;
mod helm;
mod logs;
mod objects;
mod tables;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use wheelhouse_core::{Context, Control, Error, KubeconfigSource, ProgramMessage, ResourceType};

use crate::engine::{Api, ContextGroup, Engine};
pub use cluster::InventedCluster;
#[cfg(test)]
pub use tables::columns;

/// The file with the contexts. It does not exist.
const FILE: &str = "/Users/mina/.kube/config";

/// An invented terminal with the contexts `staging`, `production`, and `lab`.
///
/// The authentication for `lab` fails.
#[derive(Debug)]
pub struct InventedEngine {
    pub staging: Arc<InventedCluster>,
    pub production: Arc<InventedCluster>,
    has_contexts: bool,
    /// Whether all contexts accept every certificate.
    skips_verification: bool,
    /// The new servers of the contexts whose kubeconfig changed.
    servers: Mutex<HashMap<String, String>>,
}

impl Default for InventedEngine {
    fn default() -> Self {
        Self {
            staging: Arc::new(InventedCluster::new(objects::staging())),
            production: Arc::new(InventedCluster::new(objects::production())),
            has_contexts: true,
            skips_verification: false,
            servers: Mutex::default(),
        }
    }
}

impl InventedEngine {
    /// Creates a terminal without a kubeconfig file.
    pub fn empty() -> Self {
        Self {
            has_contexts: false,
            ..Self::default()
        }
    }

    /// Changes the kubeconfig, so a context leads to another server.
    pub fn move_context(&self, name: &str, server: &str) {
        lock(&self.servers).insert(name.to_owned(), server.to_owned());
    }

    /// Creates a terminal whose contexts accept every certificate.
    pub fn without_verification() -> Self {
        Self {
            skips_verification: true,
            ..Self::default()
        }
    }
}

/// Returns an invented context. `program` signs the user in.
pub fn context(name: &str, namespace: &str, server: &str, program: Option<&str>) -> Context {
    Context {
        name: name.to_owned(),
        cluster: name.to_owned(),
        user: Some("mina@example.com".to_owned()),
        namespace: namespace.to_owned(),
        server: server.to_owned(),
        skips_verification: false,
        program: program.map(str::to_owned),
        is_current: name == "staging",
        source: KubeconfigSource::file(FILE),
    }
}

impl Engine for InventedEngine {
    fn contexts(&self, added: &[PathBuf]) -> Vec<ContextGroup> {
        let contexts = [
            ("staging", "shop", "https://192.168.4.10:6443", None),
            (
                "production",
                "shop",
                "https://k8s.eu-west.example.com",
                Some("aws"),
            ),
            ("lab", "default", "https://k8s.lab.example.com", Some("aws")),
        ];
        let contexts = contexts
            .into_iter()
            .filter(|_| self.has_contexts)
            .map(|(name, namespace, server, program)| {
                let servers = lock(&self.servers);
                let server = servers.get(name).map_or(server, String::as_str);
                Context {
                    skips_verification: self.skips_verification,
                    ..context(name, namespace, server, program)
                }
            })
            .collect();
        let terminal = ContextGroup {
            files: vec![FILE.into()],
            contexts: Ok(contexts),
        };
        let added = added.iter().map(|path| ContextGroup {
            files: vec![path.clone()],
            contexts: Err(Error::Kubeconfig {
                path: path.clone(),
                message: "the file has no contexts".to_owned(),
            }),
        });
        [terminal].into_iter().chain(added).collect()
    }

    fn connect(
        &self,
        context: &Context,
        is_protected: bool,
        _: &Control,
    ) -> Result<Arc<dyn Api>, Error> {
        let server = lock(&self.servers).get(&context.name).cloned();
        if let Some(server) = server.filter(|server| *server != context.server) {
            return Err(Error::ServerChanged {
                context: context.name.clone(),
                server,
            });
        }
        let cluster = match context.name.as_str() {
            "staging" => &self.staging,
            "production" => &self.production,
            _ => {
                return Err(Error::Authentication {
                    program: "aws".to_owned(),
                    message: ProgramMessage::invented(
                        "Error when retrieving token from sso: Token has expired and refresh failed",
                    ),
                });
            }
        };
        cluster.connect(&context.name, is_protected);
        Ok(cluster.clone())
    }
}

/// Returns a type that the invented clusters have.
pub fn resource(kind: &str) -> ResourceType {
    cluster::resources()
        .into_iter()
        .map(|resource| resource.resource)
        .find(|resource| resource.kind == kind)
        .expect("the invented clusters have the type")
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}
