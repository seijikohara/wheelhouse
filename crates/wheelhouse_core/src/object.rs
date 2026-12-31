//! The complete content of objects.

use std::{collections::BTreeMap, fmt, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use serde_json::Value;

use crate::{
    Error,
    resource::{ObjectKey, Owner},
};

/// An object of a cluster. The debug output contains only the name, because an
/// object can contain secret values.
#[derive(Clone, PartialEq, Eq)]
pub struct Object {
    json: Arc<Value>,
    key: ObjectKey,
}

impl Object {
    /// Creates an object from its JSON form. The function removes the managed
    /// fields, which describe only the history of the object.
    ///
    /// # Errors
    ///
    /// Returns an error if the value has no type.
    pub fn new(mut json: Value) -> Result<Self, Error> {
        for field in ["apiVersion", "kind"] {
            if json[field].as_str().is_none_or(str::is_empty) {
                return Err(Error::Invalid(format!("The object has no {field:?}")));
            }
        }
        if let Some(metadata) = json["metadata"].as_object_mut() {
            metadata.remove("managedFields");
        }
        let text = |field: &str| json["metadata"][field].as_str().map(str::to_owned);
        let key = ObjectKey {
            namespace: text("namespace"),
            name: text("name").unwrap_or_default(),
        };
        Ok(Self {
            json: Arc::new(json),
            key,
        })
    }

    /// Reads the objects of a manifest. A manifest can contain several documents
    /// and lists. The function accepts the same YAML as `kubectl`.
    ///
    /// # Errors
    ///
    /// Returns an error if the text is not valid, or if an object has no type or
    /// no name. The error does not contain values of the text.
    pub fn parse_manifest(yaml: &str) -> Result<Vec<Self>, Error> {
        let options = serde_saphyr::options! {
            // `kubectl` reads 0644 as an octal number.
            legacy_octal_numbers: true,
            with_snippet: false,
        };
        let documents: Vec<Value> = serde_saphyr::from_multiple_with_options(yaml, options)
            .map_err(|error| Error::Yaml(error.to_string()))?;
        let mut objects = Vec::new();
        for document in documents {
            match document["items"].as_array() {
                Some(items) if document["kind"] == "List" => {
                    for item in items {
                        objects.push(Self::new(item.clone())?);
                    }
                }
                _ => objects.push(Self::new(document)?),
            }
        }
        if let Some(object) = objects.iter().find(|object| object.key.name.is_empty()) {
            return Err(Error::Invalid(format!("The {} has no name", object.kind())));
        }
        Ok(objects)
    }

    /// Returns the JSON form.
    pub fn json(&self) -> &Value {
        &self.json
    }

    /// Returns the YAML form for the user.
    pub fn yaml(&self) -> String {
        to_yaml(&self.json)
    }

    /// Returns the name and the namespace.
    pub fn key(&self) -> &ObjectKey {
        &self.key
    }

    /// Returns the name.
    pub fn name(&self) -> &str {
        &self.key.name
    }

    /// Returns the namespace.
    pub fn namespace(&self) -> Option<&str> {
        self.key.namespace.as_deref()
    }

    /// Returns the group and the version of the type.
    pub fn api_version(&self) -> &str {
        self.json["apiVersion"].as_str().unwrap_or_default()
    }

    /// Returns the type.
    pub fn kind(&self) -> &str {
        self.json["kind"].as_str().unwrap_or_default()
    }

    /// Returns the identifier. Another object with the same name has another one.
    pub fn uid(&self) -> &str {
        self.json["metadata"]["uid"].as_str().unwrap_or_default()
    }

    /// Returns the version of the content.
    pub fn resource_version(&self) -> &str {
        self.json["metadata"]["resourceVersion"]
            .as_str()
            .unwrap_or_default()
    }

    /// Returns the labels.
    pub fn labels(&self) -> BTreeMap<&str, &str> {
        let labels = self.json["metadata"]["labels"].as_object().into_iter();
        labels
            .flatten()
            .filter_map(|(name, value)| Some((name.as_str(), value.as_str()?)))
            .collect()
    }

    /// Returns the time of the creation.
    pub fn created_at(&self) -> Option<Timestamp> {
        read_time(&self.json["metadata"]["creationTimestamp"])
    }

    /// Returns the decoded values of a config map or a secret. Other types have no
    /// values.
    pub fn values(&self) -> BTreeMap<&str, Content> {
        let decode = |value: &str| STANDARD.decode(value).ok();
        let is_secret = self.kind() == "Secret";
        let read = |field: &str, is_encoded: bool| {
            let values = self.json[field].as_object().into_iter().flatten();
            values.filter_map(move |(name, value)| {
                let value = value.as_str()?;
                let value = if is_encoded {
                    decode(value)?
                } else {
                    value.as_bytes().to_vec()
                };
                Some((name.as_str(), Content(value)))
            })
        };
        if !is_secret && self.kind() != "ConfigMap" {
            return BTreeMap::new();
        }
        read("data", is_secret)
            .chain(read("binaryData", true))
            .collect()
    }

    /// Returns whether the cluster deletes the object.
    pub fn is_ending(&self) -> bool {
        self.json["metadata"]["deletionTimestamp"].is_string()
    }

    /// Returns the objects that this object belongs to.
    pub fn owners(&self) -> Vec<Owner> {
        Owner::read_all(&self.json["metadata"])
    }
}

/// The value of a key in a config map or a secret. The debug output contains only
/// the length.
#[derive(Clone, PartialEq, Eq)]
pub struct Content(Vec<u8>);

impl Content {
    /// Returns the bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Returns the text. Returns `None` if the value is not a text.
    pub fn as_text(&self) -> Option<&str> {
        str::from_utf8(&self.0).ok()
    }
}

impl From<Vec<u8>> for Content {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Content {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Content({} bytes)", self.0.len())
    }
}

impl fmt::Debug for Object {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Object({} {}", self.api_version(), self.kind())?;
        if let Some(namespace) = self.namespace() {
            write!(formatter, " {namespace}/{})", self.name())
        } else {
            write!(formatter, " {})", self.name())
        }
    }
}

/// Writes a value as YAML.
pub(crate) fn to_yaml(value: &Value) -> String {
    let options = serde_saphyr::ser_options! {
        // A folded text is hard to compare and to copy.
        folded_wrap_chars: usize::MAX,
    };
    // A JSON value has no content that YAML cannot express.
    serde_saphyr::to_string_with_options(value, options)
        .unwrap_or_else(|error| format!("# {error}\n"))
}

/// Reads a time of the Kubernetes API.
pub(crate) fn read_time(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The reviews compare the lines of two texts, so an update of the YAML crate must
    /// keep the layout.
    const LAYOUT: &str = r#"apiVersion: v1
data:
  comma: a, b
  date: "2026-01-01"
  empty: ""
  hex: "0x1F"
  kept: |+
    a

    b

  "null": "null"
  number: "1.10"
  octal: "0644"
  "on": "off"
  quote: it's "quoted"
  script: |
    #!/bin/sh
    	echo a
  star: "*"
  "yes": "no"
kind: ConfigMap
metadata:
  annotations:
    json: "{\"a\": [1, 2]}"
    note: "a: b # c"
  labels: {}
  name: a
spec:
  args:
  - --a
  - '-'
  - ""
  - "1"
  flag: true
  items: []
  nested:
  - - 1
    - 2.5
  - - a: null
  size: 18446744073709551615
"#;

    #[test]
    fn a_manifest_has_the_same_meaning_as_in_kubectl() {
        let objects = Object::parse_manifest(
            "# A comment\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: a}\n\
             data: {on: 'yes', mode: 0644, flag: yes}\n---\n---\napiVersion: v1\nkind: List\n\
             items:\n- {apiVersion: v1, kind: Pod, metadata: {name: b, namespace: shop}}\n",
        )
        .unwrap();
        assert_eq!(objects.len(), 2);
        assert_eq!(objects[0].json()["data"]["mode"], 420);
        assert_eq!(objects[0].json()["data"]["flag"], true);
        assert_eq!(objects[1].namespace(), Some("shop"));
    }

    #[test]
    fn an_incomplete_manifest_is_an_error() {
        for (yaml, message) in [
            ("a: 1", "The object has no \"apiVersion\""),
            ("apiVersion: v1\nkind: Pod", "The Pod has no name"),
            ("apiVersion: v1", "The object has no \"kind\""),
        ] {
            let error = Object::parse_manifest(yaml).unwrap_err();
            assert_eq!(error, Error::Invalid(message.to_owned()));
        }
        let error = Object::parse_manifest("data:\n  password: hunter2: x").unwrap_err();
        assert!(matches!(&error, Error::Yaml(message) if message.contains("line 2")));
        assert!(!error.to_string().contains("hunter2"));
        assert_eq!(Object::parse_manifest(""), Ok(Vec::new()));
    }

    #[test]
    fn the_yaml_form_keeps_every_value() {
        let content = json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": "a", "managedFields": [{"manager": "kubectl"}]},
            "data": {
                "octal": "0644", "yes": "no", "number": "1.10", "empty": "",
                "script": "#!/bin/sh\necho a\n", "long": "a word ".repeat(40),
                "indented": "  a\n b", "end": "a\n\n", "time": "2026-01-01T00:00:00Z",
            },
        });
        let object = Object::new(content.clone()).unwrap();
        assert!(object.json()["metadata"]["managedFields"].is_null());
        let yaml = object.yaml();
        assert!(
            yaml.contains("script: |\n    #!/bin/sh\n    echo a\n"),
            "{yaml}"
        );
        assert!(yaml.contains(&"a word ".repeat(40)), "{yaml}");
        assert_eq!(Object::parse_manifest(&yaml).unwrap(), [object]);
    }

    #[test]
    fn the_yaml_form_has_a_stable_layout() {
        // GPUI turns on a feature of `serde_json` that keeps the order of the keys. The keys
        // are in the alphabetical order, so the result is the same without the feature.
        let content = json!({
            "apiVersion": "v1",
            "data": {
                "comma": "a, b", "date": "2026-01-01", "empty": "", "hex": "0x1F",
                "kept": "a\n\nb\n\n", "null": "null", "number": "1.10", "octal": "0644",
                "on": "off", "quote": "it's \"quoted\"", "script": "#!/bin/sh\n\techo a\n",
                "star": "*", "yes": "no",
            },
            "kind": "ConfigMap",
            "metadata": {
                "annotations": {"json": "{\"a\": [1, 2]}", "note": "a: b # c"},
                "labels": {}, "name": "a",
            },
            "spec": {
                "args": ["--a", "-", "", "1"], "flag": true, "items": [], "nested": [[1, 2.5], [{"a": null}]],
                "size": 18_446_744_073_709_551_615_u64,
            },
        });
        let yaml = to_yaml(&content);
        assert_eq!(yaml, LAYOUT);
        let objects = Object::parse_manifest(&yaml).unwrap();
        assert_eq!(*objects[0].json(), content);
    }

    #[test]
    fn the_debug_output_hides_the_content() {
        let secret = Object::new(json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {"name": "login", "namespace": "shop"},
            "data": {"password": "aHVudGVyMg=="},
        }))
        .unwrap();
        assert_eq!(format!("{secret:?}"), "Object(v1 Secret shop/login)");
        let values = secret.values();
        assert_eq!(values["password"].as_text(), Some("hunter2"));
        assert_eq!(format!("{values:?}"), "{\"password\": Content(7 bytes)}");
    }

    #[test]
    fn a_config_map_has_texts_and_bytes() {
        let config_map = Object::new(json!({
            "apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "a"},
            "data": {"text": "aGk="}, "binaryData": {"bytes": "/w=="},
        }))
        .unwrap();
        let values = config_map.values();
        assert_eq!(values["text"].as_text(), Some("aGk="));
        assert_eq!(values["bytes"].as_bytes(), [0xff]);
        assert_eq!(values["bytes"].as_text(), None);
    }
}
