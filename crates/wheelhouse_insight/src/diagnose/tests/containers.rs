//! Containers that end, that fail a probe, or that cannot start.

use super::*;

/// Creates a pod whose container ends again and again.
fn crashing_pod(name: &str, terminated: Value) -> Value {
    broken_pod(
        name,
        json!({
            "restartCount": 5,
            "state": {"waiting": {"reason": "CrashLoopBackOff"}},
            "lastState": {"terminated": terminated},
        }),
    )
}

/// Changes the specification of the first container.
fn with_container(mut pod: Value, changes: Value) -> Value {
    merge(&mut pod["spec"]["containers"][0], changes);
    pod
}

fn memory_limit(pod: Value) -> Value {
    with_container(pod, json!({"resources": {"limits": {"memory": "128Mi"}}}))
}

/// Creates a pod that restarted some time ago, and that runs again.
fn restarted_pod(restarts: i64, code: i64, reason: &str, time: &str) -> Value {
    let mut pod = pod("api-1-a");
    merge(
        &mut pod["status"]["containerStatuses"][0],
        json!({
            "restartCount": restarts,
            "lastState": {"terminated": {
                "exitCode": code, "reason": reason, "startedAt": LONG_AGO, "finishedAt": time,
            }},
        }),
    );
    pod
}

#[test]
fn a_container_above_its_memory_limit() {
    let killed = json!({"exitCode": 137, "reason": "OOMKilled"});
    let finding = only(findings_of([memory_limit(crashing_pod("api-1-a", killed))]));
    assert_eq!(finding.problem, Problem::OutOfMemory);
    assert_eq!(finding.severity, Severity::Critical);
    assert_eq!(finding.title, "api runs out of memory");
    assert_eq!(finding.subject.kind, "Deployment");
    assert_eq!(names(&finding.affected), ["api-1-a"]);
    assert!(finding.explanation.contains("its limit of 128Mi"));
    assert!(has_field(&finding, "terminated.reason", "OOMKilled"));
    assert!(has_field(&finding, "resources.limits.memory", "128Mi"));
    let logs = finding.logs.unwrap();
    assert_eq!((logs.container.as_str(), logs.previous), ("app", true));
}

#[test]
fn a_node_without_free_memory_ends_a_container_without_a_limit() {
    let killed = json!({"exitCode": 137, "reason": "OOMKilled"});
    let finding = only(findings_of([crashing_pod("api-1-a", killed)]));
    assert_eq!(finding.problem, Problem::OutOfMemory);
    assert!(finding.explanation.contains("no memory limit"));
}

#[test]
fn a_kill_for_another_reason_is_not_out_of_memory() {
    let killed = json!({"exitCode": 137, "reason": "Error"});
    let finding = only(findings_of([memory_limit(crashing_pod("api-1-a", killed))]));
    assert_eq!(finding.problem, Problem::Crash);
    assert!(finding.explanation.contains("The most likely cause is"));
}

#[test]
fn each_exit_code_has_its_explanation() {
    for (code, problem, title, explanation) in [
        (
            0,
            Problem::Crash,
            "api stops right after each start",
            "exit code 0",
        ),
        (
            1,
            Problem::Crash,
            "api keeps crashing with exit code 1",
            "is in its log",
        ),
        (
            2,
            Problem::Crash,
            "api keeps crashing with exit code 2",
            "wrong arguments",
        ),
        (
            42,
            Problem::Crash,
            "api keeps crashing with exit code 42",
            "is in its log",
        ),
        (
            126,
            Problem::StartFailure,
            "api cannot run its start command",
            "permission to execute",
        ),
        (
            127,
            Problem::StartFailure,
            "api cannot find its start command",
            "did not find",
        ),
        (
            128,
            Problem::Crash,
            "api keeps crashing with exit code 128",
            "is in its log",
        ),
        (134, Problem::Crash, "api keeps aborting", "signal 6"),
        (
            135,
            Problem::Crash,
            "api keeps crashing with signal 7",
            "exit code 135",
        ),
        (
            137,
            Problem::Crash,
            "api is killed again and again",
            "signal 9",
        ),
        (
            139,
            Problem::Crash,
            "api crashes with a memory access error",
            "signal 11",
        ),
        (
            143,
            Problem::Crash,
            "api is stopped again and again",
            "signal 15",
        ),
        (
            255,
            Problem::Crash,
            "api keeps crashing with exit code 255",
            "is in its log",
        ),
    ] {
        let ended = json!({"exitCode": code, "reason": "Error"});
        let finding = only(findings_of([crashing_pod("api-1-a", ended)]));
        assert_eq!((finding.problem, finding.title.as_str()), (problem, title));
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );
        assert!(finding.logs.is_some());
    }
}

#[test]
fn a_container_without_an_exit_code_still_has_an_explanation() {
    let finding = only(findings_of([crashing_pod("api-1-a", json!({}))]));
    assert_eq!(finding.title, "api keeps crashing");
}

#[test]
fn a_lost_container_has_no_real_exit_code() {
    for reason in ["ContainerStatusUnknown", "Unknown"] {
        let lost = json!({"exitCode": 255, "reason": reason});
        let finding = only(findings_of([crashing_pod("api-1-a", lost)]));
        assert_eq!(finding.title, "api lost its container");
    }
}

#[test]
fn the_log_in_the_message_explains_the_crash() {
    let ended = |message: &str| json!({"exitCode": 1, "reason": "Error", "message": message});
    let known = "Error: listen EADDRINUSE: address already in use :::8080";
    let finding = only(findings_of([crashing_pod("api-1-a", ended(known))]));
    let clue = crate::explain_log(known).unwrap().explanation;
    assert!(
        finding.explanation.ends_with(&clue),
        "{}",
        finding.explanation
    );

    let finding = only(findings_of([crashing_pod("api-1-a", ended("goodbye"))]));
    assert!(finding.explanation.contains("is in its log"));
}

#[test]
fn each_failure_of_the_runtime_has_its_explanation() {
    let runc = "failed to create containerd task: failed to create shim task: OCI runtime create \
                failed: runc create failed: unable to start container process: ";
    for (message, problem, title) in [
        (
            r#"error during container init: exec: "serve": executable file not found in $PATH"#,
            Problem::StartFailure,
            "api cannot find its start command",
        ),
        (
            r#"error during container init: exec: "/run.sh": permission denied"#,
            Problem::StartFailure,
            "api cannot run its start command",
        ),
        (
            r#"error during container init: exec: "/app": exec format error"#,
            Problem::StartFailure,
            "api has an image for another type of processor",
        ),
        (
            r#"error during container init: error mounting "/a" to rootfs at "/b": not a directory"#,
            Problem::StartFailure,
            "api cannot mount a file or a folder",
        ),
        (
            "container init was OOM-killed (memory limit too low?)",
            Problem::OutOfMemory,
            "api has a memory limit that is too low",
        ),
        (
            "something else",
            Problem::StartFailure,
            "api cannot start its container",
        ),
    ] {
        let message = format!("{runc}{message}");
        // The first pod waits for the next start, and the second one failed now.
        let ended = json!({"exitCode": 128, "reason": "StartError", "message": message});
        for pod in [
            crashing_pod("api-1-a", ended),
            waiting_pod("api-1-a", "RunContainerError", &message),
        ] {
            let finding = only(findings_of([pod]));
            assert_eq!((finding.problem, finding.title.as_str()), (problem, title));
            assert_eq!(finding.logs, None, "the program never started");
        }
    }
}

#[test]
fn a_program_that_ended_by_itself_is_no_failure_of_the_runtime() {
    // The message of a program can contain the same words.
    let ended = json!({"exitCode": 1, "reason": "Error", "message": "permission denied: /data"});
    let finding = only(findings_of([crashing_pod("api-1-a", ended)]));
    assert_eq!(finding.problem, Problem::Crash);
}

#[test]
fn a_container_that_may_not_run_as_root() {
    let root =
        "container has runAsNonRoot and image will run as root (pod: \"api\", container: app)";
    let finding = only(findings_of([waiting_pod(
        "api-1-a",
        "CreateContainerConfigError",
        root,
    )]));
    assert_eq!(finding.problem, Problem::SecurityContext);
    assert!(finding.explanation.contains("without a `USER` instruction"));

    let text = "container has runAsNonRoot and image has non-numeric user (node), cannot verify \
                user is non-root";
    let finding = only(findings_of([waiting_pod(
        "api-1-a",
        "CreateContainerConfigError",
        text,
    )]));
    assert_eq!(finding.problem, Problem::SecurityContext);
    assert!(finding.explanation.contains("names its user with a text"));

    let other = "cannot find volume \"a\" to mount into container \"app\"";
    let finding = only(findings_of([waiting_pod(
        "api-1-a",
        "CreateContainerConfigError",
        other,
    )]));
    assert_eq!(finding.problem, Problem::StartFailure);
}

/// Creates a pod that restarted after a failed probe, and the two events.
fn pod_with_failed_probe(kind: &str, probe: Value, answer: &str) -> Vec<Value> {
    let ended = json!({"exitCode": 137, "reason": "Error", "startedAt": "2026-12-30T11:50:00Z"});
    let pod = with_container(
        crashing_pod("api-1-a", ended),
        json!({format!("{kind}Probe"): probe}),
    );
    let title = format!(
        "{}{} probe failed: {answer}",
        kind[..1].to_uppercase(),
        &kind[1..]
    );
    let killing = format!("Container app failed {kind} probe, will be restarted");
    vec![
        event(&pod, "Unhealthy", &title, RECENTLY),
        event(&pod, "Killing", &killing, RECENTLY),
        pod,
    ]
}

#[test]
fn a_failed_probe_restarts_a_container() {
    let http = json!({"httpGet": {"path": "/healthz", "port": 8080}});
    let answer = "HTTP probe failed with statuscode: 503";
    let finding = only(findings_of(pod_with_failed_probe(
        "liveness",
        http.clone(),
        answer,
    )));
    assert_eq!(finding.problem, Problem::FailedProbe);
    assert_eq!(
        finding.title,
        "api restarts because its liveness probe fails"
    );
    assert!(
        finding
            .explanation
            .contains("a request to `/healthz` on port 8080")
    );
    assert!(finding.explanation.contains("status 503"));
    assert!(has_event(&finding, "Killing") && has_event(&finding, "Unhealthy"));
    assert!(steps(&finding).contains("startupProbe"));

    let finding = only(findings_of(pod_with_failed_probe("startup", http, answer)));
    assert_eq!(
        finding.title,
        "api restarts because its startup probe fails"
    );
    assert!(steps(&finding).contains("failureThreshold"));
}

#[test]
fn a_probe_that_failed_in_an_earlier_run_does_not_explain_the_crash() {
    let mut objects = pod_with_failed_probe("liveness", json!({}), "x");
    // The last run started after the event.
    objects[2]["status"]["containerStatuses"][0]["lastState"]["terminated"]["startedAt"] =
        "2026-12-30T11:56:00Z".into();
    assert_eq!(only(findings_of(objects)).problem, Problem::Crash);

    // The event names another container.
    let mut objects = pod_with_failed_probe("liveness", json!({}), "x");
    objects[1]["message"] = "Container proxy failed liveness probe, will be restarted".into();
    assert_eq!(only(findings_of(objects)).problem, Problem::Crash);
}

#[test]
fn a_program_that_is_not_ready() {
    let http = json!({"httpGet": {"path": "/ready", "port": "web"}});
    for (probe, answer, explanation, step) in [
        (
            &http,
            "HTTP probe failed with statuscode: 404",
            "status 404",
            "Correct the `path`",
        ),
        (
            &http,
            "HTTP probe failed with statuscode: 401",
            "no permission",
            "needs no login",
        ),
        (
            &http,
            "HTTP probe failed with statuscode: 500",
            "reports a problem",
            "Look in the log",
        ),
        (
            &json!({"tcpSocket": {"port": 5432}}),
            "dial tcp 10.0.0.1:5432: connect: connection refused",
            "listens on another port",
            "Compare the port",
        ),
        (
            &http,
            "Get \"http://10.0.0.1/ready\": context deadline exceeded",
            "within 1 second.",
            "timeoutSeconds",
        ),
        (
            &json!({"grpc": {"port": 9000}, "timeoutSeconds": 5}),
            "timeout: failed to connect service within 5s",
            "within 5 seconds.",
            "timeoutSeconds",
        ),
        (
            &json!({"exec": {"command": ["cat", "/tmp/ready"]}}),
            "cat: /tmp/ready: No such file or directory",
            "the command `cat /tmp/ready`",
            "Run the check",
        ),
    ] {
        let running = json!({"state": {"running": {"startedAt": LONG_AGO}}});
        let pod = with_container(
            broken_pod("api-1-a", running),
            json!({"readinessProbe": probe}),
        );
        let message = format!("Readiness probe failed: {answer}");
        let finding = only(findings_of([
            event(&pod, "Unhealthy", &message, RECENTLY),
            pod,
        ]));
        assert_eq!(finding.problem, Problem::NotReady);
        assert_eq!(finding.title, "api runs, but is not ready");
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );
        assert!(steps(&finding).contains(step), "{}", steps(&finding));
    }
}

#[test]
fn a_program_may_need_a_moment_to_become_ready() {
    let probe = json!({"readinessProbe": {"tcpSocket": {"port": 80}, "periodSeconds": 10}});
    let pod_since = |time: &str| {
        let running = json!({"state": {"running": {"startedAt": time}}});
        with_container(broken_pod("api-1-a", running), probe.clone())
    };
    // The patience is 3 × 10 seconds for the probe, and 2 minutes.
    assert_healthy(&findings_of([pod_since("2026-12-30T11:57:30Z")]));
    assert_eq!(findings_of([pod_since("2026-12-30T11:57:29Z")]).len(), 1);

    // The startup probe did not succeed yet.
    let mut starting = pod_since(LONG_AGO);
    starting["status"]["containerStatuses"][0]["started"] = false.into();
    assert_healthy(&findings_of([starting]));
}

#[test]
fn a_container_that_restarts_from_time_to_time() {
    let finding = only(findings_of([restarted_pod(3, 1, "Error", RECENTLY)]));
    assert_eq!(finding.problem, Problem::Crash);
    assert_eq!(finding.severity, Severity::Warning);
    assert!(
        finding.explanation.contains("3 restarts"),
        "{}",
        finding.explanation
    );

    // Two restarts are an incident, and a restart of yesterday is over.
    assert_healthy(&findings_of([restarted_pod(2, 1, "Error", RECENTLY)]));
    assert_healthy(&findings_of([restarted_pod(9, 1, "Error", LONG_AGO)]));
    // A program that ends without an error is not broken.
    assert_healthy(&findings_of([restarted_pod(9, 0, "Completed", RECENTLY)]));
}

#[test]
fn a_recent_restart_without_memory_is_a_warning() {
    let finding = only(findings_of([memory_limit(restarted_pod(
        1,
        137,
        "OOMKilled",
        RECENTLY,
    ))]));
    assert_eq!(
        (finding.problem, finding.severity),
        (Problem::OutOfMemory, Severity::Warning)
    );
    assert_healthy(&findings_of([memory_limit(restarted_pod(
        1,
        137,
        "OOMKilled",
        LONG_AGO,
    ))]));
}

#[test]
fn a_first_end_can_be_an_accident() {
    let ended = |restarts: i64| {
        let state = json!({"terminated": {"exitCode": 1, "reason": "Error"}});
        broken_pod("api-1-a", json!({"restartCount": restarts, "state": state}))
    };
    assert_healthy(&findings_of([ended(0)]));
    assert_eq!(only(findings_of([ended(1)])).problem, Problem::Crash);
}

#[test]
fn the_title_names_the_container_only_if_the_pod_has_many() {
    let mut pod = crashing_pod("api-1-a", json!({"exitCode": 1}));
    let containers = pod["spec"]["containers"].as_array_mut().unwrap();
    containers.push(json!({"name": "proxy"}));
    let finding = only(findings_of([pod]));
    assert_eq!(
        finding.title,
        "api (container app) keeps crashing with exit code 1"
    );
}

#[test]
fn a_failed_init_container_blocks_the_pod() {
    let mut pod = waiting_pod("api-1-a", "PodInitializing", "");
    pod["spec"]["initContainers"] = json!([{"name": "migrate", "image": "shop/migrate"}]);
    pod["status"]["initContainerStatuses"] = json!([{
        "name": "migrate",
        "ready": false,
        "restartCount": 4,
        "state": {"waiting": {"reason": "CrashLoopBackOff"}},
        "lastState": {"terminated": {"exitCode": 1, "reason": "Error"}},
    }]);
    let finding = only(findings_of([pod]));
    assert_eq!(
        finding.title,
        "api (container migrate) keeps crashing with exit code 1"
    );
    assert_eq!(finding.logs.unwrap().container, "migrate");
}

#[test]
fn an_init_container_may_work_for_a_long_time() {
    let mut pod = waiting_pod("api-1-a", "PodInitializing", "");
    pod["spec"]["initContainers"] = json!([{"name": "migrate"}]);
    pod["status"]["initContainerStatuses"] = json!([{
        "name": "migrate", "ready": false, "restartCount": 0,
        "state": {"running": {"startedAt": LONG_AGO}},
    }]);
    assert_healthy(&findings_of([pod]));
}
