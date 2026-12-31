//! The Helm releases in words and as texts.

use wheelhouse_core::{Error, Object, Release, ReleaseContent, ReleaseStore};
use wheelhouse_insight::Health;

use super::{
    diff::Document,
    secret::{comparable_yaml, readable_yaml},
};

/// Returns the meaning of the state of a release.
pub fn health(release: &Release) -> Health {
    match release.status.as_str() {
        "deployed" => Health::Good,
        "failed" => Health::Bad,
        "superseded" | "uninstalled" => Health::Off,
        "unknown" | "unreadable" => Health::Unknown,
        // The other states end with an operation, such as `pending-upgrade`.
        _ => Health::Pending,
    }
}

/// Returns the state of a release as a person writes it, such as "Pending upgrade".
pub fn state(release: &Release) -> String {
    let text = release.status.replace('-', " ");
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "Unknown".to_owned(),
    }
}

/// Returns the type of the objects that contain a release.
pub fn store_name(store: ReleaseStore) -> &'static str {
    match store {
        ReleaseStore::Secrets => "Secrets",
        ReleaseStore::ConfigMaps => "ConfigMaps",
    }
}

/// Returns the objects of a release without the values of its secrets.
///
/// # Errors
///
/// Returns an error if the manifest is not valid YAML.
pub fn manifest(content: &ReleaseContent) -> Result<String, Error> {
    let objects = Object::parse_manifest(&content.manifest)?;
    let texts: Vec<String> = objects.iter().map(readable_yaml).collect();
    Ok(texts.join("---\n"))
}

/// Returns the values and the objects of two revisions for a comparison.
///
/// # Errors
///
/// Returns an error if one of the manifests is not valid YAML.
pub fn documents(before: &ReleaseContent, after: &ReleaseContent) -> Result<Vec<Document>, Error> {
    let old = Object::parse_manifest(&before.manifest)?;
    let new = Object::parse_manifest(&after.manifest)?;
    let is_same = |first: &Object, second: &Object| {
        first.kind() == second.kind() && first.key() == second.key()
    };
    let name = |object: &Object| format!("{}/{}.yaml", object.kind(), object.name());
    let mut documents = vec![Document {
        name: "values.yaml".to_owned(),
        before: before.values.clone(),
        after: after.values.clone(),
    }];
    documents.extend(new.iter().map(|object| {
        let earlier = old.iter().find(|earlier| is_same(earlier, object));
        Document {
            name: name(object),
            before: earlier
                .map(|earlier| comparable_yaml(earlier, None))
                .unwrap_or_default(),
            after: comparable_yaml(object, earlier),
        }
    }));
    let removed = old
        .iter()
        .filter(|object| !new.iter().any(|other| is_same(object, other)));
    documents.extend(removed.map(|object| Document {
        name: name(object),
        before: comparable_yaml(object, None),
        after: String::new(),
    }));
    Ok(documents)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(token: &str, extra: &str) -> ReleaseContent {
        ReleaseContent {
            release: Release {
                name: "api".to_owned(),
                namespace: "shop".to_owned(),
                revision: 1,
                status: "pending-upgrade".to_owned(),
                chart: "api".to_owned(),
                chart_version: "1.0.0".to_owned(),
                app_version: None,
                description: String::new(),
                updated_at: None,
                store: ReleaseStore::default(),
                uid: String::new(),
                problem: None,
            },
            values: "a: 1\n".to_owned(),
            chart_values: String::new(),
            manifest: format!(
                "---\n# Source: api/secret.yaml\napiVersion: v1\nkind: Secret\nmetadata:\n  \
                 name: api\ndata:\n  token: {token}\n{extra}"
            ),
            notes: String::new(),
        }
    }

    const MAP: &str = "---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: old\n";

    #[test]
    fn the_state_is_a_sentence_part() {
        let release = content("YQ==", "").release;
        assert_eq!(state(&release), "Pending upgrade");
        assert_eq!(health(&release), Health::Pending);
    }

    #[test]
    fn an_unreadable_release_has_no_known_state() {
        let release = Release {
            status: "unreadable".to_owned(),
            ..content("YQ==", "").release
        };
        assert_eq!(state(&release), "Unreadable");
        assert_eq!(health(&release), Health::Unknown);
    }

    #[test]
    fn the_manifest_hides_the_values_of_secrets() {
        let text = manifest(&content("aHVudGVyMg==", MAP)).unwrap();
        assert!(text.contains("name: old") && text.contains("token:"));
        assert!(!text.contains("aHVudGVyMg=="));
    }

    #[test]
    fn the_documents_contain_new_and_removed_objects() {
        let documents = documents(&content("YQ==", MAP), &content("Yg==", "")).unwrap();
        let names: Vec<_> = documents
            .iter()
            .map(|document| document.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["values.yaml", "Secret/api.yaml", "ConfigMap/old.yaml"]
        );
        assert_eq!(documents[0].before, documents[0].after);
        // The value changed, but the text contains neither of the values.
        assert_ne!(documents[1].before, documents[1].after);
        assert!(!documents[1].after.contains("Yg=="));
        assert_eq!(documents[2].after, "");
    }
}
