//! The chain of objects that leads to the cause of a problem.
//!
//! The page of problems draws the chain. All links are intact, except for the last
//! joint, which leads to the cause.

use std::collections::{HashMap, VecDeque};

use gpui_kit::SharedString;
use wheelhouse_insight::{Evidence, Finding, ObjectRef, Problem, Relation, RelationKind, Target};

/// The longest way from the subject to the cause.
const MAX_STEPS: usize = 4;

/// A link of the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// What the link is, such as "Deployment" or "Container".
    pub kind: SharedString,
    /// The name of the object, or the cause in a few words.
    pub name: SharedString,
    /// The object that the user can open.
    pub object: Option<ObjectRef>,
}

impl Link {
    fn object(object: &ObjectRef) -> Self {
        Self {
            kind: object.kind.clone().into(),
            name: object.name.clone().into(),
            object: Some(object.clone()),
        }
    }

    fn cause(kind: &'static str, name: impl Into<SharedString>) -> Self {
        Self {
            kind: kind.into(),
            name: name.into(),
            object: None,
        }
    }
}

/// Returns the links from the entry to the cause. The joint before the last link is the
/// broken one.
pub fn chain(finding: &Finding, relations: &[Relation]) -> Vec<Link> {
    let mut objects = way(finding, relations);
    if let Some(entry) = entry(&finding.subject, relations) {
        objects.insert(0, entry);
    }
    let last = objects.last().copied().unwrap_or(&finding.subject);
    let mut links: Vec<Link> = objects.into_iter().map(Link::object).collect();
    links.push(cause(finding, last, relations));
    links
}

/// Returns the objects from the subject to the pod with the problem.
fn way<'a>(finding: &'a Finding, relations: &'a [Relation]) -> Vec<&'a ObjectRef> {
    let subject = &finding.subject;
    let target = finding.logs.as_ref().map(|logs| &logs.pod).or_else(|| {
        let mut affected = finding.affected.iter();
        affected.find(|object| object.kind == "Pod")
    });
    let Some(target) = target.filter(|target| *target != subject) else {
        return vec![subject];
    };
    let mut steps: HashMap<&ObjectRef, Vec<&ObjectRef>> = HashMap::new();
    for relation in relations {
        let is_step = matches!(relation.kind, RelationKind::Owns | RelationKind::Selects);
        if is_step && relation.target == Target::Found {
            steps.entry(&relation.from).or_default().push(&relation.to);
        }
    }
    let mut waiting = VecDeque::from([vec![subject]]);
    while let Some(way) = waiting.pop_front() {
        let last = way[way.len() - 1];
        if last == target {
            return way;
        }
        if way.len() < MAX_STEPS {
            for next in steps.get(last).into_iter().flatten() {
                waiting.push_back(way.iter().copied().chain([*next]).collect());
            }
        }
    }
    // A list of the user can miss the objects between both.
    vec![subject, target]
}

/// Returns the ingress in front of a broken service.
fn entry<'a>(subject: &ObjectRef, relations: &'a [Relation]) -> Option<&'a ObjectRef> {
    relations
        .iter()
        .find(|relation| relation.kind == RelationKind::RoutesTo && relation.to == *subject)
        .map(|relation| &relation.from)
}

fn cause(finding: &Finding, last: &ObjectRef, relations: &[Relation]) -> Link {
    let container = || {
        let name = finding.logs.as_ref().map(|logs| logs.container.clone());
        Link::cause(
            "Container",
            name.unwrap_or_else(|| "not running".to_owned()),
        )
    };
    let missing = |kind: &str| {
        let sources = [last, &finding.subject];
        relations
            .iter()
            .find(|relation| {
                relation.target == Target::Missing
                    && !relation.is_optional
                    && sources.contains(&&relation.from)
                    && (kind.is_empty() || relation.to.kind == kind)
            })
            .map(|relation| Link {
                object: None,
                kind: format!("No {}", relation.to.kind).into(),
                ..Link::object(&relation.to)
            })
    };
    match finding.problem {
        Problem::OutOfMemory
        | Problem::FailedProbe
        | Problem::Crash
        | Problem::StartFailure
        | Problem::SecurityContext
        | Problem::SlowStart
        | Problem::NotReady
        | Problem::FailedPod
        | Problem::FailedJob => container(),
        Problem::ImagePull => {
            let image = field(finding, "image").map(|image| {
                let short = image.rsplit('/').next().unwrap_or(image);
                short.to_owned()
            });
            Link::cause("Image", image.unwrap_or_else(|| "not available".to_owned()))
        }
        Problem::MissingConfiguration => {
            missing("").unwrap_or_else(|| Link::cause("Setting", "missing"))
        }
        Problem::BrokenIngress => {
            missing("Service").unwrap_or_else(|| Link::cause("Service", "not found"))
        }
        Problem::NoMatchingPods => {
            let selector = field(finding, "selector").map(|selector| {
                let selector = selector.replace(['{', '}', '"'], "").replace(':', "=");
                format!("no pod matches {selector}")
            });
            Link::cause(
                "Pods",
                selector.unwrap_or_else(|| "none matches".to_owned()),
            )
        }
        Problem::NodeNotReady => Link::cause("Kubelet", "does not answer"),
        Problem::NodePressure => Link::cause("Resources", "almost used up"),
        Problem::Unschedulable => Link::cause("Node", "none has room"),
        Problem::Volume => missing("PersistentVolumeClaim")
            .unwrap_or_else(|| Link::cause("Volume", "not available")),
        Problem::PodNetwork => Link::cause("Address", "not assigned"),
        Problem::Evicted => Link::cause("Node", "ran out of resources"),
        Problem::RejectedPods => Link::cause("New pods", "rejected"),
        Problem::StuckRollout => Link::cause("New pods", "not ready"),
        Problem::Schedule => Link::cause("Job", "not started"),
        Problem::WrongPort => Link::cause("Port", "nothing listens"),
        Problem::UnboundClaim => Link::cause("Volume", "not bound"),
        Problem::Autoscaler => Link::cause("Metrics", "not available"),
        Problem::Certificate => Link::cause("Certificate", "end of validity"),
        Problem::StuckDeletion => Link::cause("Finalizer", "does not finish"),
    }
}

/// Returns the value of the field in the evidence whose path ends with a name.
fn field<'a>(finding: &'a Finding, end: &str) -> Option<&'a str> {
    finding.evidence.iter().find_map(|evidence| match evidence {
        Evidence::Field { path, value, .. } if path.ends_with(end) => Some(value.as_str()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::Timestamp;
    use wheelhouse_core::{Control, Query};

    use super::*;
    use crate::{
        engine::Api as _,
        model::{
            KindId,
            insight::{Input, Output},
        },
        testing::InventedEngine,
    };

    fn explain() -> Output {
        let cluster = InventedEngine::default().staging;
        let control = Control::default();
        let resources = cluster.resources(&control).unwrap();
        let kinds = resources.iter().map(|resource| {
            let query = Query::namespace("shop");
            let objects = cluster.objects(&resource.resource, &query, &control);
            let objects = objects.unwrap().into_iter().map(Into::into).collect();
            (KindId::of(&resource.resource), objects, true)
        });
        Input {
            kinds: kinds.collect(),
        }
        .explain(Timestamp::now())
    }

    #[test]
    fn a_chain_leads_from_the_entry_to_the_cause() {
        let output = explain();
        let chains: BTreeMap<Problem, String> = output
            .findings
            .iter()
            .map(|finding| {
                let links = chain(finding, &output.relations);
                let kinds: Vec<_> = links.iter().map(|link| link.kind.to_string()).collect();
                let end = links.last().unwrap().name.clone();
                (finding.problem, format!("{}: {end}", kinds.join(" > ")))
            })
            .collect();
        let expected = [
            (
                Problem::Crash,
                "Deployment > ReplicaSet > Pod > Container: api",
            ),
            (
                Problem::ImagePull,
                "Deployment > ReplicaSet > Pod > Image: checkout:1.10.0-rc2",
            ),
            (
                Problem::NoMatchingPods,
                "Ingress > Service > Pods: no pod matches app=search-v2",
            ),
        ];
        let expected = expected.map(|(problem, chain)| (problem, chain.to_owned()));
        assert_eq!(chains, BTreeMap::from(expected));
    }

    #[test]
    fn an_unknown_way_still_has_both_ends() {
        let output = explain();
        let crash = output.findings.iter();
        let crash = crash
            .clone()
            .find(|finding| finding.problem == Problem::Crash);
        let links = chain(crash.unwrap(), &[]);
        let kinds: Vec<&str> = links.iter().map(|link| link.kind.as_ref()).collect();
        assert_eq!(kinds, ["Deployment", "Pod", "Container"]);
    }
}
