//! Compares the measured usage of processors and memory with the settings.

use std::{collections::BTreeMap, ops::Add};

use jiff::Timestamp;
use serde_json::Value;

use crate::{
    Error,
    connection::Connection,
    object::{Object, read_time},
    resource::{ObjectKey, ResourceType},
    watch::{Objects, Query, list},
};

const METRICS_GROUP: &str = "metrics.k8s.io";
const METRICS_VERSION: &str = "v1beta1";
/// The HTTP status while the metrics server does not answer.
const SERVICE_UNAVAILABLE: u16 = 503;

/// Amounts of processor time and memory. `None` means that there is no value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amounts {
    /// The processor time in thousandths of a processor.
    pub cpu_millis: Option<u64>,
    /// The memory in bytes.
    pub memory_bytes: Option<u64>,
}

impl Amounts {
    fn read(value: &Value) -> Self {
        Self {
            cpu_millis: read_quantity(&value["cpu"], 1000.0),
            memory_bytes: read_quantity(&value["memory"], 1.0),
        }
    }

    fn combine(self, other: Self, combine: impl Fn(u64, u64) -> u64) -> Self {
        let combine = |first: Option<u64>, second: Option<u64>| match (first, second) {
            (Some(first), Some(second)) => Some(combine(first, second)),
            (first, second) => first.or(second),
        };
        Self {
            cpu_millis: combine(self.cpu_millis, other.cpu_millis),
            memory_bytes: combine(self.memory_bytes, other.memory_bytes),
        }
    }
}

impl Add for Amounts {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        self.combine(other, u64::saturating_add)
    }
}

/// Reads a quantity such as `100m` or `1.5Gi`, and rounds it up.
fn read_quantity(value: &Value, scale: f64) -> Option<u64> {
    /// The smallest difference that is not an error of the calculation.
    const PRECISION: f64 = 1e6;
    let quantity = match value {
        Value::String(text) => parse_quantity(text)?,
        value => value.as_f64()?,
    };
    let amount = ((quantity * scale * PRECISION).round() / PRECISION).ceil();
    // The conversion limits the value to the range of the type.
    (amount >= 0.0).then_some(amount as u64)
}

fn parse_quantity(text: &str) -> Option<f64> {
    let end = text
        .find(|letter: char| !(letter.is_ascii_digit() || matches!(letter, '.' | '+' | '-')))
        .unwrap_or(text.len());
    let (number, suffix) = text.split_at(end);
    let factor = match suffix {
        "" => 1.0,
        "n" => 1e-9,
        "u" => 1e-6,
        "m" => 1e-3,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        "Ki" => 2_f64.powi(10),
        "Mi" => 2_f64.powi(20),
        "Gi" => 2_f64.powi(30),
        "Ti" => 2_f64.powi(40),
        "Pi" => 2_f64.powi(50),
        "Ei" => 2_f64.powi(60),
        // The exponent form, such as `12e6`.
        _ => return text.parse().ok(),
    };
    Some(number.parse::<f64>().ok()? * factor)
}

/// The usage that metrics-server measured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measurement {
    /// The pod or the node.
    pub key: ObjectKey,
    /// The end of the measurement.
    pub measured_at: Option<Timestamp>,
    /// The usage of the whole pod or node.
    pub total: Amounts,
    /// The usage of each container of a pod.
    pub containers: BTreeMap<String, Amounts>,
}

impl Measurement {
    fn read(object: &Object) -> Self {
        let json = object.json();
        let containers: BTreeMap<String, Amounts> = json["containers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|container| {
                let name = container["name"].as_str()?.to_owned();
                Some((name, Amounts::read(&container["usage"])))
            })
            .collect();
        Self {
            key: object.key().clone(),
            measured_at: read_time(&json["timestamp"]),
            total: containers
                .values()
                .fold(Amounts::read(&json["usage"]), |sum, usage| sum + *usage),
            containers,
        }
    }
}

/// Reads the measured usage of nodes.
pub(crate) async fn measure_nodes(connection: &Connection) -> Result<Vec<Measurement>, Error> {
    let nodes = ResourceType::cluster_wide(METRICS_GROUP, METRICS_VERSION, "NodeMetrics", "nodes");
    measure(connection, &nodes, &Query::default()).await
}

/// Reads the measured usage of pods.
pub(crate) async fn measure_pods(
    connection: &Connection,
    query: &Query,
) -> Result<Vec<Measurement>, Error> {
    let pods = ResourceType::namespaced(METRICS_GROUP, METRICS_VERSION, "PodMetrics", "pods");
    measure(connection, &pods, query).await
}

async fn measure(
    connection: &Connection,
    resource: &ResourceType,
    query: &Query,
) -> Result<Vec<Measurement>, Error> {
    match list(connection, &Objects::of(resource), resource, query).await {
        Ok(objects) => Ok(objects.iter().map(Measurement::read).collect()),
        Err(
            Error::NotFound(_)
            | Error::Rejected {
                code: SERVICE_UNAVAILABLE,
                ..
            },
        ) => Err(Error::NoMetrics),
        Err(error) => Err(error),
    }
}

/// The usage and the settings of a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerUsage {
    /// The name.
    pub name: String,
    /// The measured usage. `None` means that there is no measurement.
    pub used: Option<Amounts>,
    /// The amounts that the scheduler reserves.
    pub requests: Amounts,
    /// The highest amounts.
    pub limits: Amounts,
}

/// The usage and the settings of a pod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodUsage {
    /// The measured usage. `None` means that there is no measurement.
    pub used: Option<Amounts>,
    /// The amounts that the scheduler reserves for the whole pod.
    pub requests: Amounts,
    /// The highest amounts of the whole pod.
    pub limits: Amounts,
    /// The containers that run during the whole life of the pod.
    pub containers: Vec<ContainerUsage>,
}

impl PodUsage {
    /// Compares a pod with its measurement.
    pub fn new(pod: &Object, measurement: Option<&Measurement>) -> Self {
        let spec = &pod.json()["spec"];
        let list = |field: &str| spec[field].as_array().into_iter().flatten();
        // An init container with this policy runs beside the main containers.
        let sidecars = list("initContainers").filter(|container| is_sidecar(container));
        let containers = sidecars.chain(list("containers")).map(|container| {
            let name = container["name"].as_str().unwrap_or_default();
            let used = measurement.and_then(|usage| usage.containers.get(name));
            ContainerUsage {
                used: used.copied(),
                requests: Amounts::read(&container["resources"]["requests"]),
                limits: Amounts::read(&container["resources"]["limits"]),
                name: name.to_owned(),
            }
        });
        Self {
            used: measurement.map(|measurement| measurement.total),
            requests: pod_amounts(spec, "requests"),
            limits: pod_amounts(spec, "limits"),
            containers: containers.collect(),
        }
    }
}

fn is_sidecar(container: &Value) -> bool {
    container["restartPolicy"] == "Always"
}

/// Calculates the amounts of a pod in the same way as the scheduler.
fn pod_amounts(spec: &Value, kind: &str) -> Amounts {
    let list = |field: &str| spec[field].as_array().into_iter().flatten();
    let amounts = |container: &Value| Amounts::read(&container["resources"][kind]);
    // The init containers run one after another, but the sidecars stay.
    let (mut sidecars, mut start) = (Amounts::default(), Amounts::default());
    for container in list("initContainers") {
        let needed = sidecars + amounts(container);
        if is_sidecar(container) {
            sidecars = needed;
        }
        start = start.combine(needed, u64::max);
    }
    let main = list("containers").fold(sidecars, |sum, container| sum + amounts(container));
    let calculated = main.combine(start, u64::max);
    // The settings of the whole pod replace those of its containers.
    let own = amounts(spec);
    let mut result = Amounts {
        cpu_millis: own.cpu_millis.or(calculated.cpu_millis),
        memory_bytes: own.memory_bytes.or(calculated.memory_bytes),
    };
    let overhead = Amounts::read(&spec["overhead"]);
    let adds_overhead = kind == "requests";
    if adds_overhead || result.cpu_millis.is_some() {
        result.cpu_millis = (result + overhead).cpu_millis;
    }
    if adds_overhead || result.memory_bytes.is_some() {
        result.memory_bytes = (result + overhead).memory_bytes;
    }
    result
}

/// The usage of a node together with the settings of its pods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeUsage {
    /// The measured usage. `None` means that there is no measurement.
    pub used: Option<Amounts>,
    /// The amounts that the scheduler reserved.
    pub requests: Amounts,
    /// The sum of the limits. It can be higher than the capacity.
    pub limits: Amounts,
    /// The amounts that the node offers to pods.
    pub capacity: Amounts,
    /// The number of pods.
    pub pods: usize,
    /// The highest number of pods.
    pub pod_capacity: Option<u64>,
}

impl NodeUsage {
    /// Compares a node with its measurement and its pods. The function ignores the
    /// pods of other nodes and the pods that ended.
    pub fn new<'a>(
        node: &Object,
        pods: impl IntoIterator<Item = &'a Object>,
        measurement: Option<&Measurement>,
    ) -> Self {
        let capacity = &node.json()["status"]["allocatable"];
        let mut usage = Self {
            used: measurement.map(|measurement| measurement.total),
            requests: Amounts::default(),
            limits: Amounts::default(),
            capacity: Amounts::read(capacity),
            pods: 0,
            pod_capacity: read_quantity(&capacity["pods"], 1.0),
        };
        let runs_here = |pod: &&Object| {
            let pod = pod.json();
            let has_ended = ["Succeeded", "Failed"]
                .iter()
                .any(|phase| pod["status"]["phase"] == *phase);
            pod["spec"]["nodeName"] == node.name() && !has_ended
        };
        for pod in pods.into_iter().filter(runs_here) {
            let spec = &pod.json()["spec"];
            usage.requests = usage.requests + pod_amounts(spec, "requests");
            usage.limits = usage.limits + pod_amounts(spec, "limits");
            usage.pods += 1;
        }
        usage
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Control, testing::FakeServer};

    #[test]
    fn a_cluster_can_have_no_metrics() {
        // The first cluster has no metrics server, and the second a broken one.
        for (code, message) in [(404, "the server could not find it"), (503, "unavailable")] {
            let server = FakeServer::start(move |_, answer| {
                answer.json(code, &json!({"kind": "Status", "message": message}));
            });
            let measurements = server.connect().measure_nodes(&Control::default());
            assert_eq!(measurements, Err(Error::NoMetrics));
        }
    }

    fn amounts(cpu_millis: u64, memory_bytes: u64) -> Amounts {
        Amounts {
            cpu_millis: Some(cpu_millis),
            memory_bytes: Some(memory_bytes),
        }
    }

    #[test]
    fn reads_every_form_of_a_quantity() {
        for (text, millis) in [
            ("100m", 100),
            ("0.1", 100),
            ("2", 2000),
            ("1234567n", 2),
            ("0", 0),
            ("1e3", 1_000_000),
            ("1k", 1_000_000),
        ] {
            assert_eq!(read_quantity(&json!(text), 1000.0), Some(millis), "{text}");
        }
        for (text, bytes) in [
            ("128974848", 128_974_848),
            ("129e6", 129_000_000),
            ("129M", 129_000_000),
            ("123Mi", 128_974_848),
            ("1.5Gi", 1_610_612_736),
            ("1E", 1_000_000_000_000_000_000),
        ] {
            assert_eq!(read_quantity(&json!(text), 1.0), Some(bytes), "{text}");
        }
        for text in ["", "abc", "1x", "Mi"] {
            assert_eq!(read_quantity(&json!(text), 1.0), None, "{text}");
        }
        assert_eq!(read_quantity(&Value::Null, 1.0), None);
    }

    #[test]
    fn a_pod_needs_the_highest_amounts_of_its_phases() {
        let container = |name: &str, cpu: &str, memory: &str| json!({"name": name, "resources": {"requests": {"cpu": cpu, "memory": memory}}});
        let mut sidecar = container("proxy", "100m", "50");
        sidecar["restartPolicy"] = "Always".into();
        let mut spec = json!({
            "nodeName": "node-1",
            "initContainers": [sidecar, container("setup", "2", "10")],
            "containers": [container("web", "500m", "100"), container("log", "100m", "200")],
        });
        // The setup and the proxy need 2100m, and the others together 700m.
        assert_eq!(pod_amounts(&spec, "requests"), amounts(2100, 350));
        assert_eq!(pod_amounts(&spec, "limits"), Amounts::default());
        spec["overhead"] = json!({"cpu": "10m", "memory": "1"});
        assert_eq!(pod_amounts(&spec, "requests"), amounts(2110, 351));
        assert_eq!(pod_amounts(&spec, "limits"), Amounts::default());
        spec["resources"] = json!({"requests": {"cpu": "1"}});
        assert_eq!(pod_amounts(&spec, "requests"), amounts(1010, 351));

        let pod = |phase: &str| {
            Object::new(json!({
                "apiVersion": "v1", "kind": "Pod", "metadata": {"name": "a"},
                "spec": spec, "status": {"phase": phase},
            }))
            .unwrap()
        };
        let measured = Object::new(json!({
            "apiVersion": "metrics.k8s.io/v1beta1", "kind": "PodMetrics",
            "metadata": {"name": "a"},
            "containers": [
                {"name": "web", "usage": {"cpu": "1500000n", "memory": "1Ki"}},
                {"name": "log", "usage": {"cpu": "1m", "memory": "1Ki"}},
            ],
        }))
        .unwrap();
        let measurement = Measurement::read(&measured);
        let usage = PodUsage::new(&pod("Running"), Some(&measurement));
        assert_eq!(usage.used, Some(amounts(3, 2048)));
        let names: Vec<_> = usage.containers.iter().map(|usage| &*usage.name).collect();
        assert_eq!(names, ["proxy", "web", "log"]);
        assert_eq!(usage.containers[0].used, None);
        assert_eq!(usage.containers[1].used, Some(amounts(2, 1024)));

        let node = Object::new(json!({
            "apiVersion": "v1", "kind": "Node", "metadata": {"name": "node-1"},
            "status": {"allocatable": {"cpu": "4", "memory": "1Ki", "pods": "110"}},
        }))
        .unwrap();
        let pods = [pod("Running"), pod("Running"), pod("Succeeded")];
        let usage = NodeUsage::new(&node, &pods, None);
        assert_eq!((usage.pods, usage.pod_capacity), (2, Some(110)));
        assert_eq!(usage.requests, amounts(2020, 702));
        assert_eq!(usage.capacity, amounts(4000, 1024));
        assert_eq!(usage.used, None);
    }
}
