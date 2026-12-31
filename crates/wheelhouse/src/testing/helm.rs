//! The invented Helm releases.

use jiff::{SignedDuration, Timestamp};
use wheelhouse_core::{
    Namespaces, Release, ReleaseContent, ReleaseStore, ReleaseUpgrade, ReviewedUpgrade,
};

/// The newest version of every chart.
const NEWEST: &str = "30.0.0";

fn release(namespace: &str, name: &str, version: &str, revision: u32, days: i64) -> Release {
    Release {
        name: name.to_owned(),
        namespace: namespace.to_owned(),
        revision,
        status: "deployed".to_owned(),
        chart: name.to_owned(),
        chart_version: version.to_owned(),
        app_version: Some(version.to_owned()),
        description: "Upgrade complete".to_owned(),
        updated_at: Some(Timestamp::now() - SignedDuration::from_hours(24 * days)),
        store: ReleaseStore::default(),
        uid: String::new(),
        problem: None,
    }
}

pub fn releases(namespaces: &Namespaces) -> Vec<Release> {
    let mut releases = vec![
        release("shop", "edge-proxy", "5.4.1", 7, 12),
        release("shop", "orders-db", "18.1.3", 3, 90),
        Release {
            status: "failed".to_owned(),
            description: "Upgrade \"search\" failed: context deadline exceeded".to_owned(),
            ..release("shop", "search", "2.1.0", 4, 1)
        },
        release("payments", "ledger", "7.3.1", 12, 14),
        Release {
            store: ReleaseStore::ConfigMaps,
            ..release("payments", "rates", "1.9.2", 2, 40)
        },
    ];
    if let Namespaces::Some(names) = namespaces {
        releases.retain(|release| names.contains(&release.namespace));
    }
    releases
}

/// Returns a revision whose secret contains another release.
pub fn damaged(release: &Release) -> Release {
    let (name, revision) = (&release.name, release.revision);
    let problem = format!(
        "The Secret \"sh.helm.release.v1.{name}.v{revision}\" contains another release than its \
         labels name. Find out who created it"
    );
    Release {
        status: "unreadable".to_owned(),
        description: problem.clone(),
        problem: Some(problem),
        chart: String::new(),
        chart_version: String::new(),
        app_version: None,
        updated_at: None,
        ..release.clone()
    }
}

pub fn history(release: &Release) -> Vec<Release> {
    (1..=release.revision)
        .rev()
        .take(3)
        .map(|revision| Release {
            revision,
            status: if revision == release.revision {
                release.status.clone()
            } else {
                "superseded".to_owned()
            },
            updated_at: release.updated_at.map(|time| {
                let revisions = i64::from(release.revision - revision);
                time - SignedDuration::from_hours(24 * 11 * revisions)
            }),
            ..release.clone()
        })
        .collect()
}

pub fn content(release: &Release) -> ReleaseContent {
    let replicas = release.revision.min(3);
    ReleaseContent {
        release: release.clone(),
        values: format!("replicaCount: {replicas}\nservice:\n  type: ClusterIP\n"),
        chart_values: "replicaCount: 1\nresources: {}\nservice:\n  type: ClusterIP\n".to_owned(),
        manifest: format!(
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {name}\nspec:\n  replicas: {replicas}\n  template:\n    spec:\n      containers:\n        - name: {name}\n          image: registry.example.com/{name}:{version}\n",
            name = release.name,
            version = release.chart_version,
        ),
        notes: String::new(),
    }
}

/// Returns the effect of an upgrade.
pub fn review(upgrade: &ReleaseUpgrade) -> ReviewedUpgrade {
    let before = content(&upgrade.release);
    let version = upgrade.version.as_deref().unwrap_or(NEWEST).to_owned();
    let release = Release {
        revision: upgrade.release.revision + 1,
        status: "pending-upgrade".to_owned(),
        app_version: Some(version.clone()),
        chart_version: version,
        description: "Dry run complete".to_owned(),
        ..upgrade.release.clone()
    };
    ReviewedUpgrade {
        upgrade: upgrade.clone(),
        before,
        after: ReleaseContent {
            values: upgrade.values.clone(),
            ..content(&release)
        },
        hooks: vec!["Job/migrate".to_owned()],
        folder_digest: None,
    }
}
