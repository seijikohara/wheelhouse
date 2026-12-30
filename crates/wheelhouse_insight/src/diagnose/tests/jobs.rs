//! Jobs and CronJobs.

use super::*;

fn job(name: &str, end: Option<(&str, &str)>, time: &str) -> Value {
    let conditions: Vec<Value> = end
        .into_iter()
        .map(|(kind, reason)| {
            json!({
                "type": kind, "status": "True", "reason": reason, "message": "Some message",
                "lastTransitionTime": time,
            })
        })
        .collect();
    object(
        "batch/v1",
        "Job",
        name,
        json!({
            "metadata": {"creationTimestamp": time},
            "spec": {"activeDeadlineSeconds": 600},
            "status": {"failed": 2, "failedIndexes": "1,3", "conditions": conditions},
        }),
    )
}

/// Creates a pod of the Job `import` that ended.
fn failed_run(code: i64, reason: &str) -> Value {
    let state = json!({"terminated": {"exitCode": code, "reason": reason}});
    let pod = object(
        "v1",
        "Pod",
        "import-a",
        json!({
            "spec": {"restartPolicy": "Never", "containers": [{"name": "app"}]},
            "status": {"phase": "Failed", "containerStatuses": [{"name": "app", "state": state}]},
        }),
    );
    controlled_by(pod, "batch/v1", "Job", "import")
}

#[test]
fn each_end_of_a_failed_job_has_its_explanation() {
    for (reason, explanation) in [
        ("BackoffLimitExceeded", "gave up after 2 failed attempts"),
        (
            "DeadlineExceeded",
            "time limit of 10 minutes (`activeDeadlineSeconds`)",
        ),
        ("PodFailurePolicy", "A rule in `podFailurePolicy`"),
        ("FailedIndexes", "indexes `1,3`"),
        ("Unknown", "Kubernetes reports: Some message."),
    ] {
        let finding = only(findings(&[job(
            "import",
            Some(("Failed", reason)),
            LONG_AGO,
        )]));
        assert_eq!(finding.problem, Problem::FailedJob);
        assert_eq!(finding.title, "import failed");
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );
    }
}

#[test]
fn the_last_pod_explains_the_failure_of_a_job() {
    let failed = job("import", Some(("Failed", "BackoffLimitExceeded")), LONG_AGO);
    let finding = only(findings(&[failed.clone(), failed_run(1, "Error")]));
    assert!(finding.explanation.contains("exit code 1"));
    assert_eq!(finding.logs.unwrap().pod.name, "import-a");
    let finding = only(findings(&[failed, failed_run(137, "OOMKilled")]));
    assert!(finding.explanation.contains("OOMKilled"));

    // The exit code of a stopped program is no cause.
    let late = job("import", Some(("Failed", "DeadlineExceeded")), LONG_AGO);
    let finding = only(findings(&[late, failed_run(143, "Error")]));
    assert!(!finding.explanation.contains("exit code"));
    assert!(finding.logs.is_some());
}

#[test]
fn a_job_that_completed_or_that_runs_is_no_problem() {
    assert_healthy(&findings(&[job(
        "import",
        Some(("Complete", "")),
        LONG_AGO,
    )]));
    // The Job starts another pod after the first error.
    assert_healthy(&findings(&[
        job("import", None, LONG_AGO),
        failed_run(1, "Error"),
    ]));
    let suspended = with(
        job("import", None, LONG_AGO),
        json!({"spec": {"suspend": true}}),
    );
    assert_healthy(&findings(&[suspended]));
}

fn cron_job(spec: Value) -> Value {
    let status = json!({"lastScheduleTime": "2026-12-30T11:00:00Z"});
    object(
        "batch/v1",
        "CronJob",
        "report",
        json!({"spec": spec, "status": status}),
    )
}

fn run(name: &str, end: Option<(&str, &str)>, time: &str) -> Value {
    controlled_by(job(name, end, time), "batch/v1", "CronJob", "report")
}

#[test]
fn a_cron_job_whose_last_runs_failed() {
    let failed = Some(("Failed", "BackoffLimitExceeded"));
    let success = Some(("Complete", ""));
    let (first, second, third) = (
        "2026-12-30T08:00:00Z",
        "2026-12-30T09:00:00Z",
        "2026-12-30T10:00:00Z",
    );
    let finding = only(findings(&[
        cron_job(json!({})),
        run("report-1", failed, first),
        run("report-2", success, second),
        run("report-3", failed, third),
    ]));
    assert_eq!(finding.title, "report failed in its last run");
    assert_eq!(names(&finding.affected), ["report-3"]);

    let finding = only(findings(&[
        cron_job(json!({})),
        run("report-1", success, first),
        run("report-2", failed, second),
        run("report-3", failed, third),
        // The next run has no result yet.
        run("report-4", None, JUST_NOW),
    ]));
    assert_eq!(finding.title, "report failed in its last 2 runs");

    // A later success shows that the problem is over.
    assert_healthy(&findings(&[
        cron_job(json!({})),
        run("report-1", failed, first),
        run("report-2", success, second),
    ]));
}

#[test]
fn a_cron_job_that_cannot_start_its_jobs() {
    let spec = json!({"schedule": "61 * * * *", "timeZone": "Asia/Tokio"});
    let cron_job = cron_job(spec);
    for (reason, message, title) in [
        (
            "UnParseableCronJobSchedule",
            "unparseable schedule for cronjob: 61 * * * *",
            "report never runs: its schedule is not valid",
        ),
        (
            "UnknownTimeZone",
            "invalid timeZone: \"Asia/Tokio\": unknown time zone Asia/Tokio",
            "report never runs: its time zone is unknown",
        ),
        (
            "MissSchedule",
            "Missed scheduled time to start a job",
            "report missed a run",
        ),
        (
            "FailedCreate",
            "Error creating job: forbidden",
            "report cannot start its Job",
        ),
    ] {
        let failure = event(&cron_job, reason, message, RECENTLY);
        let finding = only(findings(&[cron_job.clone(), failure.clone()]));
        assert_eq!(finding.problem, Problem::Schedule);
        assert_eq!(finding.title, title);

        // A suspended CronJob does not need to run.
        let suspended = with(cron_job.clone(), json!({"spec": {"suspend": true}}));
        assert_healthy(&findings(&[suspended, failure]));
        // A correction or a later run solved the problem.
        let solved = with(
            cron_job.clone(),
            json!({
                "spec": {"schedule": "1 * * * *", "timeZone": "Asia/Tokyo"},
                "status": {"lastScheduleTime": JUST_NOW},
            }),
        );
        assert_healthy(&findings(&[
            solved,
            event(&cron_job, reason, message, RECENTLY),
        ]));
    }
}

#[test]
fn a_schedule_that_contains_the_old_one_is_another_schedule() {
    let old = "unparseable schedule: \"* * * * 1-8\" : end of range (8) above maximum (6)";
    for (schedule, count) in [("* * * * 1-8", 1), ("* * * * 1", 0), ("* * * * 1-6", 0)] {
        let cron_job = cron_job(json!({"schedule": schedule}));
        let failure = event(&cron_job, "UnparseableSchedule", old, RECENTLY);
        assert_eq!(findings(&[cron_job, failure]).len(), count, "{schedule}");
    }
}
