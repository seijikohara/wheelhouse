//! The `kubectl` and `helm` commands that match the operations of the app.

use std::fmt;

use serde_json::json;

use crate::ObjectRef;

/// The text in place of a value that must not appear on the screen.
const HIDDEN_VALUE: &str = "<value>";

/// The groups of the kinds that `kubectl` finds without the name of the group.
const BUILT_IN_GROUPS: [&str; 8] = [
    "",
    "apps",
    "autoscaling",
    "batch",
    "networking.k8s.io",
    "policy",
    "rbac.authorization.k8s.io",
    "storage.k8s.io",
];

/// An operation on a cluster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Shows the YAML of an object.
    Get(ObjectRef),
    /// Shows the state of an object and its events.
    Describe(ObjectRef),
    /// Shows the events of an object.
    Events(ObjectRef),
    /// Shows the log of a pod, or of all pods of a workload.
    Logs {
        /// The pod or the workload.
        object: ObjectRef,
        /// The container. `None` means all containers.
        container: Option<String>,
        /// Whether to show the log of the container before the last restart.
        previous: bool,
        /// Whether to wait for new lines.
        follow: bool,
        /// The number of lines at the end. `None` means the whole log.
        tail: Option<u32>,
    },
    /// Starts a program with a terminal in a container.
    Exec {
        /// The pod.
        pod: ObjectRef,
        /// The container.
        container: String,
        /// The program and its arguments.
        program: Vec<String>,
    },
    /// Adds a container with other tools to a running pod.
    Debug {
        /// The pod.
        pod: ObjectRef,
        /// The image with the tools.
        image: String,
        /// The container whose processes the new container can see.
        target: String,
    },
    /// Connects a port of the Mac to a port of an object.
    PortForward {
        /// The pod, the Service, or the workload.
        object: ObjectRef,
        /// The port of the Mac.
        local: u16,
        /// The port of the object.
        remote: u16,
    },
    /// Shows what an [`Apply`](Self::Apply) would change.
    Diff {
        /// The YAML file. `None` means the standard input.
        file: Option<String>,
    },
    /// Changes objects to the state in a YAML file.
    Apply {
        /// The YAML file. `None` means the standard input.
        file: Option<String>,
        /// Whether to take over fields that another program manages.
        force_conflicts: bool,
    },
    /// Deletes an object, and creates it again from a YAML file. A failed Job needs
    /// this command to run again.
    Replace {
        /// The YAML file. `None` means the standard input.
        file: Option<String>,
    },
    /// Deletes an object.
    Delete {
        /// The object.
        object: ObjectRef,
        /// What happens to the objects that it owns.
        propagation: Propagation,
        /// The time for a clean end. `None` means the time in the pod. Zero removes
        /// the object without a confirmation from the node.
        grace_period_seconds: Option<u32>,
    },
    /// Replaces all pods of a workload one after another.
    Restart(ObjectRef),
    /// Shows the earlier versions of a workload.
    History(ObjectRef),
    /// Returns a workload to an earlier version.
    Undo {
        /// The workload.
        object: ObjectRef,
        /// The version. `None` means the version before the current one.
        revision: Option<u64>,
    },
    /// Changes the number of pods of a workload.
    Scale {
        /// The workload.
        object: ObjectRef,
        /// The new number of pods.
        replicas: u32,
    },
    /// Closes a node for new pods.
    Cordon {
        /// The name of the node.
        node: String,
    },
    /// Opens a node for new pods.
    Uncordon {
        /// The name of the node.
        node: String,
    },
    /// Closes a node, and moves its pods to other nodes.
    Drain {
        /// The name of the node.
        node: String,
        /// Whether to continue if a pod loses the data of an `emptyDir` volume.
        delete_empty_dir_data: bool,
        /// Whether to delete pods that no workload creates again.
        force: bool,
        /// The time for a clean end of each pod. `None` means the time in the pod.
        grace_period_seconds: Option<u32>,
    },
    /// Runs a CronJob now.
    RunNow {
        /// The CronJob.
        cron_job: ObjectRef,
        /// The name of the new Job.
        job: String,
    },
    /// Stops the schedule of a CronJob, or starts it again.
    Suspend {
        /// The CronJob.
        cron_job: ObjectRef,
        /// Whether to stop the schedule.
        suspend: bool,
    },
    /// Sets a key of a ConfigMap or of a Secret. The command for a Secret shows a
    /// placeholder in place of the value.
    SetKey {
        /// The ConfigMap or the Secret.
        object: ObjectRef,
        /// The key.
        key: String,
        /// The new value.
        value: String,
    },
    /// Removes a key from a ConfigMap or from a Secret.
    RemoveKey {
        /// The ConfigMap or the Secret.
        object: ObjectRef,
        /// The key.
        key: String,
    },
}

/// What happens to the objects that a deleted object owns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Propagation {
    /// The object disappears at once, and the owned objects follow.
    #[default]
    Background,
    /// The object disappears after the owned objects.
    Foreground,
    /// The owned objects stay.
    Orphan,
}

/// A `kubectl` or `helm` command.
///
/// The text form is ready for a shell. The shell reads each argument unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// The variables of the environment before the program, such as `HELM_DRIVER=configmap`.
    variables: Vec<String>,
    arguments: Vec<String>,
}

/// The release of a `helm` command.
#[derive(Clone, Copy, Debug)]
pub struct HelmRelease<'a> {
    /// The context of the kubeconfig file.
    pub context: &'a str,
    /// The namespace of the release.
    pub namespace: &'a str,
    /// The name of the release.
    pub name: &'a str,
    /// The value of `HELM_DRIVER`. `None` means the default of Helm.
    pub driver: Option<&'a str>,
}

/// The chart of a `helm` command.
#[derive(Clone, Copy, Debug)]
pub struct HelmChart<'a> {
    /// The address of the repository. `None` means that the chart has its own address.
    pub repository: Option<&'a str>,
    /// The name, the address, or the folder of the chart.
    pub chart: &'a str,
    /// The version. `None` means that the folder contains only one.
    pub version: Option<&'a str>,
}

impl Operation {
    /// Returns the `kubectl` command of the operation. Without a context, `kubectl`
    /// uses the current context of the kubeconfig file.
    pub fn command(&self, context: Option<&str>) -> Command {
        let mut arguments = vec!["kubectl".to_owned()];
        if let Some(context) = context {
            arguments.push(format!("--context={context}"));
        }
        if let Some(namespace) = self.object().and_then(|object| object.namespace.as_ref()) {
            arguments.push(format!("--namespace={namespace}"));
        }
        arguments.extend(self.arguments());
        Command {
            variables: Vec::new(),
            arguments,
        }
    }

    fn object(&self) -> Option<&ObjectRef> {
        match self {
            Self::Get(object)
            | Self::Describe(object)
            | Self::Events(object)
            | Self::Logs { object, .. }
            | Self::Exec { pod: object, .. }
            | Self::Debug { pod: object, .. }
            | Self::PortForward { object, .. }
            | Self::Delete { object, .. }
            | Self::Restart(object)
            | Self::History(object)
            | Self::Undo { object, .. }
            | Self::Scale { object, .. }
            | Self::RunNow {
                cron_job: object, ..
            }
            | Self::Suspend {
                cron_job: object, ..
            }
            | Self::SetKey { object, .. }
            | Self::RemoveKey { object, .. } => Some(object),
            Self::Diff { .. }
            | Self::Apply { .. }
            | Self::Replace { .. }
            | Self::Cordon { .. }
            | Self::Uncordon { .. }
            | Self::Drain { .. } => None,
        }
    }

    fn arguments(&self) -> Vec<String> {
        let mut arguments = Arguments::default();
        match self {
            Self::Get(object) => arguments
                .words(&["get"])
                .add(resource(object))
                .words(&["--output=yaml"]),
            Self::Describe(object) => arguments.words(&["describe"]).add(resource(object)),
            Self::Events(object) => arguments
                .words(&["events"])
                .add(format!("--for={}", resource(object))),
            Self::Logs {
                object,
                container,
                previous,
                follow,
                tail,
            } => {
                arguments.words(&["logs"]).add(resource(object));
                if object.kind != "Pod" {
                    arguments.words(&["--all-pods"]);
                }
                match container {
                    Some(container) => arguments.add(format!("--container={container}")),
                    None => arguments.words(&["--all-containers"]),
                };
                arguments
                    .flag("--previous", *previous)
                    .flag("--follow", *follow)
                    .option("--tail", *tail)
            }
            Self::Exec {
                pod,
                container,
                program,
            } => {
                arguments
                    .words(&["exec", "--stdin", "--tty"])
                    .add(resource(pod))
                    .add(format!("--container={container}"))
                    .words(&["--"]);
                arguments.0.extend_from_slice(program);
                &mut arguments
            }
            Self::Debug { pod, image, target } => arguments
                .words(&["debug", "--stdin", "--tty"])
                .add(resource(pod))
                .add(format!("--image={image}"))
                .add(format!("--target={target}")),
            Self::PortForward {
                object,
                local,
                remote,
            } => arguments
                .words(&["port-forward"])
                .add(resource(object))
                .add(format!("{local}:{remote}")),
            Self::Diff { file } => arguments
                .words(&["diff", "--server-side"])
                .add(filename(file)),
            Self::Apply {
                file,
                force_conflicts,
            } => arguments
                .words(&["apply", "--server-side"])
                .flag("--force-conflicts", *force_conflicts)
                .add(filename(file)),
            Self::Replace { file } => arguments.words(&["replace", "--force"]).add(filename(file)),
            Self::Delete {
                object,
                propagation,
                grace_period_seconds,
            } => {
                let cascade = match propagation {
                    Propagation::Background => "background",
                    Propagation::Foreground => "foreground",
                    Propagation::Orphan => "orphan",
                };
                arguments
                    .words(&["delete"])
                    .add(resource(object))
                    .add(format!("--cascade={cascade}"))
                    .option("--grace-period", *grace_period_seconds)
                    // `kubectl` refuses the period zero without this flag.
                    .flag("--force", *grace_period_seconds == Some(0))
            }
            Self::Restart(object) => arguments
                .words(&["rollout", "restart"])
                .add(resource(object)),
            Self::History(object) => arguments
                .words(&["rollout", "history"])
                .add(resource(object)),
            Self::Undo { object, revision } => arguments
                .words(&["rollout", "undo"])
                .add(resource(object))
                .option("--to-revision", *revision),
            Self::Scale { object, replicas } => arguments
                .words(&["scale"])
                .add(resource(object))
                .add(format!("--replicas={replicas}")),
            Self::Cordon { node } => arguments.words(&["cordon", node]),
            Self::Uncordon { node } => arguments.words(&["uncordon", node]),
            Self::Drain {
                node,
                delete_empty_dir_data,
                force,
                grace_period_seconds,
            } => arguments
                .words(&["drain", node, "--ignore-daemonsets"])
                .flag("--delete-emptydir-data", *delete_empty_dir_data)
                .flag("--force", *force)
                .option("--grace-period", *grace_period_seconds),
            Self::RunNow { cron_job, job } => arguments
                .words(&["create", "job", job])
                .add(format!("--from={}", resource(cron_job))),
            Self::Suspend { cron_job, suspend } => {
                arguments.patch(cron_job, &json!({"spec": {"suspend": suspend}}))
            }
            Self::SetKey { object, key, value } => {
                let patch = if object.kind == "Secret" {
                    json!({"stringData": {key: HIDDEN_VALUE}})
                } else {
                    json!({"data": {key: value}})
                };
                arguments.patch(object, &patch)
            }
            Self::RemoveKey { object, key } => {
                arguments.patch(object, &json!({"data": {key: null}}))
            }
        };
        arguments.0
    }
}

/// The arguments after the options for all commands.
#[derive(Default)]
struct Arguments(Vec<String>);

impl Arguments {
    fn words(&mut self, words: &[&str]) -> &mut Self {
        self.0.extend(words.iter().map(|word| (*word).to_owned()));
        self
    }

    fn add(&mut self, argument: String) -> &mut Self {
        self.0.push(argument);
        self
    }

    fn flag(&mut self, name: &str, is_set: bool) -> &mut Self {
        if is_set {
            self.words(&[name]);
        }
        self
    }

    fn option(&mut self, name: &str, value: Option<impl fmt::Display>) -> &mut Self {
        if let Some(value) = value {
            self.add(format!("{name}={value}"));
        }
        self
    }

    fn patch(&mut self, object: &ObjectRef, patch: &serde_json::Value) -> &mut Self {
        self.words(&["patch"])
            .add(resource(object))
            .words(&["--type=merge"])
            .add(format!("--patch={patch}"))
    }
}

/// Returns the notation of `kubectl` for an object, such as `deployment/api`.
fn resource(object: &ObjectRef) -> String {
    let kind = object.kind.to_lowercase();
    if BUILT_IN_GROUPS.contains(&object.group.as_str()) {
        format!("{kind}/{}", object.name)
    } else {
        format!("{kind}.{}/{}", object.group, object.name)
    }
}

fn filename(file: &Option<String>) -> String {
    format!("--filename={}", file.as_deref().unwrap_or("-"))
}

impl Command {
    /// Returns the `helm` command that returns a release to an earlier revision.
    pub fn roll_back_release(release: &HelmRelease<'_>, revision: u32) -> Self {
        Self::helm(release, &["rollback", release.name, &revision.to_string()])
    }

    /// Returns the `helm` command that deletes a release with its objects.
    pub fn uninstall_release(release: &HelmRelease<'_>) -> Self {
        Self::helm(release, &["uninstall", release.name])
    }

    /// Returns the `helm` command that changes the chart and the values of a release. The
    /// values are in the file `values.yaml`, because they can contain secrets.
    pub fn upgrade_release(release: &HelmRelease<'_>, chart: &HelmChart<'_>) -> Self {
        let repository = chart.repository.map(|address| format!("--repo={address}"));
        let version = chart.version.map(|version| format!("--version={version}"));
        let mut words = vec!["upgrade", release.name, chart.chart];
        words.extend(repository.as_deref());
        words.extend(version.as_deref());
        words.extend(["--reset-values", "--values=values.yaml"]);
        Self::helm(release, &words)
    }

    fn helm(release: &HelmRelease<'_>, words: &[&str]) -> Self {
        let mut arguments = Arguments::default();
        arguments
            .words(&["helm"])
            .add(format!("--kube-context={}", release.context))
            .add(format!("--namespace={}", release.namespace))
            .words(words);
        let driver = release.driver.map(|driver| format!("HELM_DRIVER={driver}"));
        Self {
            variables: driver.into_iter().collect(),
            arguments: arguments.0,
        }
    }

    /// Returns the program and its arguments without quotation marks.
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }
}

impl fmt::Display for Command {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words = self.variables.iter().chain(&self.arguments);
        for (index, argument) in words.enumerate() {
            if index > 0 {
                formatter.write_str(" ")?;
            }
            // Only these characters have no meaning in all common shells.
            let is_plain = !argument.is_empty()
                && !argument.starts_with('=')
                && argument
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.,:/=@%+".contains(&byte));
            if is_plain {
                formatter.write_str(argument)?;
            } else {
                write!(formatter, "'{}'", argument.replace('\'', r"'\''"))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::process;

    use super::*;

    fn text(operation: &Operation) -> String {
        operation.command(None).to_string()
    }

    fn api() -> ObjectRef {
        ObjectRef::new("apps", "Deployment", "shop", "api")
    }

    fn pod() -> ObjectRef {
        ObjectRef::new("", "Pod", "shop", "api-1")
    }

    #[test]
    fn the_context_and_the_namespace_come_first() {
        let restart = Operation::Restart(api());
        assert_eq!(
            restart.command(Some("prod")).to_string(),
            "kubectl --context=prod --namespace=shop rollout restart deployment/api"
        );
        let node = ObjectRef::new("", "Node", "", "node-1");
        assert_eq!(
            text(&Operation::Describe(node)),
            "kubectl describe node/node-1"
        );
    }

    #[test]
    fn a_custom_resource_has_its_group() {
        let rollout = ObjectRef::new("argoproj.io", "Rollout", "shop", "api");
        assert_eq!(
            text(&Operation::Get(rollout)),
            "kubectl --namespace=shop get rollout.argoproj.io/api --output=yaml"
        );
    }

    #[test]
    fn each_operation_has_its_command() {
        let cron_job = || ObjectRef::new("batch", "CronJob", "shop", "report");
        let logs = |object, container: Option<&str>, previous, tail| Operation::Logs {
            object,
            container: container.map(str::to_owned),
            previous,
            follow: !previous,
            tail,
        };
        let delete = |propagation, grace_period_seconds| Operation::Delete {
            object: api(),
            propagation,
            grace_period_seconds,
        };
        for (operation, expected) in [
            (Operation::Events(api()), "events --for=deployment/api"),
            (
                logs(pod(), Some("app"), true, None),
                "logs pod/api-1 --container=app --previous",
            ),
            (
                logs(api(), None, false, Some(100)),
                "logs deployment/api --all-pods --all-containers --follow --tail=100",
            ),
            (
                Operation::Exec {
                    pod: pod(),
                    container: "app".into(),
                    program: vec!["sh".into(), "-c".into(), "echo $HOME".into()],
                },
                "exec --stdin --tty pod/api-1 --container=app -- sh -c 'echo $HOME'",
            ),
            (
                Operation::Debug {
                    pod: pod(),
                    image: "busybox:1".into(),
                    target: "app".into(),
                },
                "debug --stdin --tty pod/api-1 --image=busybox:1 --target=app",
            ),
            (
                Operation::PortForward {
                    object: api(),
                    local: 8080,
                    remote: 80,
                },
                "port-forward deployment/api 8080:80",
            ),
            (
                delete(Propagation::Foreground, None),
                "delete deployment/api --cascade=foreground",
            ),
            (
                delete(Propagation::Orphan, Some(30)),
                "delete deployment/api --cascade=orphan --grace-period=30",
            ),
            (
                delete(Propagation::Background, Some(0)),
                "delete deployment/api --cascade=background --grace-period=0 --force",
            ),
            (Operation::History(api()), "rollout history deployment/api"),
            (
                Operation::Undo {
                    object: api(),
                    revision: None,
                },
                "rollout undo deployment/api",
            ),
            (
                Operation::Undo {
                    object: api(),
                    revision: Some(3),
                },
                "rollout undo deployment/api --to-revision=3",
            ),
            (
                Operation::Scale {
                    object: api(),
                    replicas: 0,
                },
                "scale deployment/api --replicas=0",
            ),
            (
                Operation::RunNow {
                    cron_job: cron_job(),
                    job: "report-now".into(),
                },
                "create job report-now --from=cronjob/report",
            ),
            (
                Operation::Suspend {
                    cron_job: cron_job(),
                    suspend: true,
                },
                r#"patch cronjob/report --type=merge '--patch={"spec":{"suspend":true}}'"#,
            ),
        ] {
            assert_eq!(
                text(&operation),
                format!("kubectl --namespace=shop {expected}")
            );
        }
    }

    #[test]
    fn the_commands_for_nodes_and_files_have_no_namespace() {
        let drain = |all: bool| Operation::Drain {
            node: "node-1".into(),
            delete_empty_dir_data: all,
            force: all,
            grace_period_seconds: all.then_some(60),
        };
        for (operation, expected) in [
            (
                Operation::Cordon {
                    node: "node-1".into(),
                },
                "cordon node-1",
            ),
            (
                Operation::Uncordon {
                    node: "node-1".into(),
                },
                "uncordon node-1",
            ),
            (drain(false), "drain node-1 --ignore-daemonsets"),
            (
                drain(true),
                "drain node-1 --ignore-daemonsets --delete-emptydir-data --force --grace-period=60",
            ),
            (
                Operation::Diff { file: None },
                "diff --server-side --filename=-",
            ),
            (
                Operation::Apply {
                    file: Some("my file.yaml".into()),
                    force_conflicts: true,
                },
                "apply --server-side --force-conflicts '--filename=my file.yaml'",
            ),
            (
                Operation::Replace {
                    file: Some("job.yaml".into()),
                },
                "replace --force --filename=job.yaml",
            ),
        ] {
            assert_eq!(text(&operation), format!("kubectl {expected}"));
        }
    }

    #[test]
    fn the_value_of_a_secret_does_not_appear() {
        let set = |kind: &str| Operation::SetKey {
            object: ObjectRef::new("", kind, "shop", "settings"),
            key: "password".into(),
            value: "it's 1".into(),
        };
        assert_eq!(
            text(&set("Secret")),
            "kubectl --namespace=shop patch secret/settings --type=merge \
             '--patch={\"stringData\":{\"password\":\"<value>\"}}'"
        );
        assert_eq!(
            text(&set("ConfigMap")),
            "kubectl --namespace=shop patch configmap/settings --type=merge \
             '--patch={\"data\":{\"password\":\"it'\\''s 1\"}}'"
        );
        let remove = Operation::RemoveKey {
            object: ObjectRef::new("", "Secret", "shop", "settings"),
            key: "password".into(),
        };
        assert!(text(&remove).ends_with(r#"'--patch={"data":{"password":null}}'"#));
    }

    #[test]
    fn a_helm_upgrade_names_the_chart_and_the_version() {
        let release = HelmRelease {
            context: "prod",
            namespace: "shop",
            name: "search",
            driver: None,
        };
        let start = "helm --kube-context=prod --namespace=shop upgrade search";
        let end = "--reset-values --values=values.yaml";
        for (repository, chart, version, expected) in [
            (
                Some("https://charts.example.com"),
                "web",
                Some("1.3.0"),
                "web --repo=https://charts.example.com --version=1.3.0",
            ),
            (None, "/charts/my web", None, "'/charts/my web'"),
        ] {
            let chart = HelmChart {
                repository,
                chart,
                version,
            };
            assert_eq!(
                Command::upgrade_release(&release, &chart).to_string(),
                format!("{start} {expected} {end}")
            );
        }
    }

    #[test]
    fn a_helm_command_has_the_same_quotation_marks() {
        let release = HelmRelease {
            context: "prod",
            namespace: "shop",
            name: "search",
            driver: None,
        };
        assert_eq!(
            Command::roll_back_release(&release, 3).to_string(),
            "helm --kube-context=prod --namespace=shop rollback search 3"
        );
        let release = HelmRelease {
            context: "my context",
            name: "a;id",
            driver: Some("configmap"),
            ..release
        };
        assert_eq!(
            Command::uninstall_release(&release).to_string(),
            "HELM_DRIVER=configmap helm '--kube-context=my context' --namespace=shop \
             uninstall 'a;id'"
        );
    }

    #[test]
    fn a_shell_reads_the_arguments_unchanged() {
        let program: Vec<String> = [
            "", "a b", "it's", "$HOME", "`id`", "a\nb", "\\", "\"", "*", "~", "=ls", "日本", "!!",
            "a;b", "{a,b}", "#", "a=b",
        ]
        .map(str::to_owned)
        .into();
        let command = Command {
            variables: Vec::new(),
            arguments: program.clone(),
        };
        for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
            let output = process::Command::new(shell)
                .args(["-c", &format!("printf '%s\\0' {command}")])
                .output()
                .unwrap();
            let printed = String::from_utf8(output.stdout).unwrap();
            let read: Vec<&str> = printed.split_terminator('\0').collect();
            assert_eq!(read, program, "{shell}");
        }
    }
}
