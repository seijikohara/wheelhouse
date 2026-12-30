//! Prints invented objects as a table, in the same way as an API server.

use serde_json::Value;
use wheelhouse_core::{Cell, Column, ColumnKind, Object, Row};

/// A column with the function that reads its cell.
struct Definition {
    name: &'static str,
    kind: ColumnKind,
    is_wide: bool,
    read: fn(&Value) -> Cell,
}

const fn column(name: &'static str, read: fn(&Value) -> Cell) -> Definition {
    Definition {
        name,
        kind: ColumnKind::Text,
        is_wide: false,
        read,
    }
}

const fn number(name: &'static str, read: fn(&Value) -> Cell) -> Definition {
    Definition {
        kind: ColumnKind::Number,
        ..column(name, read)
    }
}

const fn wide(name: &'static str, read: fn(&Value) -> Cell) -> Definition {
    Definition {
        is_wide: true,
        ..column(name, read)
    }
}

const NAME: Definition = Definition {
    kind: ColumnKind::Name,
    ..column("Name", |object| text(&object["metadata"]["name"]))
};
/// The app reads the time of the creation instead of the cell.
const AGE: Definition = Definition {
    kind: ColumnKind::Age,
    ..column("Age", |_| Cell::Empty)
};

fn text(value: &Value) -> Cell {
    match value {
        Value::String(text) => Cell::Text(text.clone()),
        Value::Number(number) => number.as_f64().map_or(Cell::Empty, Cell::Number),
        _ => Cell::Empty,
    }
}

fn number_or_zero(value: &Value) -> Cell {
    Cell::Number(value.as_f64().unwrap_or_default())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn joined<'a>(values: impl Iterator<Item = &'a Value>) -> Cell {
    let texts: Vec<&str> = values.filter_map(Value::as_str).collect();
    Cell::Text(texts.join(","))
}

fn ready_containers(pod: &Value) -> Cell {
    let containers = list(&pod["status"]["containerStatuses"]);
    let ready = containers.iter().filter(|status| status["ready"] == true);
    Cell::Text(format!("{}/{}", ready.count(), containers.len()))
}

fn pod_status(pod: &Value) -> Cell {
    let states = list(&pod["status"]["containerStatuses"]).iter();
    states
        .flat_map(|status| [&status["state"]["waiting"], &status["state"]["terminated"]])
        .find_map(|state| state["reason"].as_str())
        .map_or_else(
            || text(&pod["status"]["phase"]),
            |reason| Cell::Text(reason.to_owned()),
        )
}

fn restarts(pod: &Value) -> Cell {
    let counts = list(&pod["status"]["containerStatuses"]).iter();
    let sum = counts.filter_map(|status| status["restartCount"].as_f64());
    Cell::Number(sum.sum())
}

fn ready_replicas(object: &Value) -> Cell {
    let ready = object["status"]["readyReplicas"].as_u64().unwrap_or(0);
    let wanted = object["spec"]["replicas"].as_u64().unwrap_or(0);
    Cell::Text(format!("{ready}/{wanted}"))
}

fn images(object: &Value) -> Cell {
    let containers = list(&object["spec"]["template"]["spec"]["containers"]).iter();
    joined(containers.map(|container| &container["image"]))
}

fn definitions(kind: &str) -> Vec<Definition> {
    let middle: Vec<Definition> = match kind {
        "Pod" => vec![
            column("Ready", ready_containers),
            column("Status", pod_status),
            number("Restarts", restarts),
            wide("IP", |pod| text(&pod["status"]["podIP"])),
            wide("Node", |pod| text(&pod["spec"]["nodeName"])),
        ],
        "Deployment" => vec![
            column("Ready", ready_replicas),
            number("Up-to-date", |object| {
                number_or_zero(&object["status"]["updatedReplicas"])
            }),
            number("Available", |object| {
                number_or_zero(&object["status"]["availableReplicas"])
            }),
            wide("Images", images),
        ],
        "StatefulSet" => vec![column("Ready", ready_replicas), wide("Images", images)],
        "Service" => vec![
            column("Type", |object| text(&object["spec"]["type"])),
            column("Cluster-IP", |object| text(&object["spec"]["clusterIP"])),
            column("Port(s)", |object| {
                let ports = list(&object["spec"]["ports"]).iter();
                let ports: Vec<String> =
                    ports.map(|port| format!("{}/TCP", port["port"])).collect();
                Cell::Text(ports.join(","))
            }),
        ],
        "Ingress" => vec![
            column("Class", |object| text(&object["spec"]["ingressClassName"])),
            column("Hosts", |object| {
                joined(
                    list(&object["spec"]["rules"])
                        .iter()
                        .map(|rule| &rule["host"]),
                )
            }),
        ],
        "CronJob" => vec![
            column("Schedule", |object| text(&object["spec"]["schedule"])),
            column("Suspend", |object| {
                Cell::Text(if object["spec"]["suspend"] == true {
                    "True".to_owned()
                } else {
                    "False".to_owned()
                })
            }),
        ],
        "ConfigMap" | "Secret" => vec![number("Data", |object| {
            Cell::Number(object["data"].as_object().map_or(0, |data| data.len()) as f64)
        })],
        "Node" => vec![
            column("Status", |_| Cell::Text("Ready".to_owned())),
            column("Version", |object| {
                text(&object["status"]["nodeInfo"]["kubeletVersion"])
            }),
        ],
        "Certificate" => vec![column("Secret", |object| {
            text(&object["spec"]["secretName"])
        })],
        "PersistentVolumeClaim" => vec![
            column("Status", |object| text(&object["status"]["phase"])),
            column("Capacity", |object| {
                text(&object["status"]["capacity"]["storage"])
            }),
            column("Storageclass", |object| {
                text(&object["spec"]["storageClassName"])
            }),
        ],
        "Event" => vec![
            column("Type", |object| text(&object["type"])),
            column("Reason", |object| text(&object["reason"])),
            column("Message", |object| text(&object["message"])),
        ],
        _ => Vec::new(),
    };
    [NAME].into_iter().chain(middle).chain([AGE]).collect()
}

pub fn columns(kind: &str) -> Vec<Column> {
    definitions(kind)
        .into_iter()
        .map(|definition| Column {
            name: definition.name.to_owned(),
            description: String::new(),
            kind: definition.kind,
            is_wide: definition.is_wide,
        })
        .collect()
}

pub fn row(object: &Object) -> Row {
    let labels = object.labels().into_iter();
    Row {
        key: object.key().clone(),
        uid: object.uid().to_owned(),
        version: object.resource_version().to_owned(),
        cells: definitions(object.kind())
            .iter()
            .map(|definition| (definition.read)(object.json()))
            .collect(),
        labels: labels
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
        owners: object.owners(),
        created_at: object.created_at(),
        is_deleting: false,
    }
}
