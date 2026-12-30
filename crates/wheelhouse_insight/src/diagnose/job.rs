//! The problems of Jobs and of CronJobs.

use jiff::Timestamp;
use serde_json::Value;

use super::{
    Diagnosis, Draft, RECENT,
    exit::explain_exit,
    pod::{failed_container, final_log},
    quote,
};
use crate::{
    ObjectRef, Problem, Severity,
    age::{count, long_duration},
    object::{condition_with, controller, text, time},
    summary::status_number,
};

/// Returns the condition of a finished Job, and whether the Job succeeded.
fn end(job: &Value) -> Option<(&Value, bool)> {
    condition_with(job, "Failed", "True")
        .map(|condition| (condition, false))
        .or_else(|| condition_with(job, "Complete", "True").map(|condition| (condition, true)))
}

/// Returns whether a message contains exactly this value.
///
/// The forms are `…: VALUE`, `…: VALUE : ERROR`, and `…: "VALUE": ERROR`. A schedule
/// can be a part of another one, so the end of the value matters.
fn names_value(message: &str, value: &str) -> bool {
    message.ends_with(&format!(": {value}"))
        || message.contains(&format!(": {value} : "))
        || message.contains(&format!("\"{value}\""))
}

impl<'a> Diagnosis<'_, 'a> {
    /// Checks the Jobs that no CronJob controls.
    pub(super) fn check_jobs(&mut self) {
        for job in self.snapshot.of_kind("batch", "Job") {
            if controller(job).is_some_and(|owner| owner["kind"] == "CronJob") {
                continue;
            }
            if let (Some((condition, false)), Some(subject)) = (end(job), ObjectRef::of(job)) {
                let draft = self
                    .failed_job(job, subject, condition, "failed")
                    .step("After the correction, delete the Job and create it again.");
                self.drafts.add(draft);
            }
        }
    }

    pub(super) fn check_cron_jobs(&mut self) {
        for cron_job in self.snapshot.of_kind("batch", "CronJob") {
            let Some(subject) = ObjectRef::of(cron_job) else {
                continue;
            };
            if let Some(draft) = self.failed_runs(cron_job, &subject) {
                self.drafts.add(draft);
            }
            if cron_job["spec"]["suspend"] != true
                && let Some(draft) = self.broken_schedule(cron_job, subject)
            {
                self.drafts.add(draft);
            }
        }
    }

    /// Reports the last run of a CronJob if it failed. An earlier failure has no
    /// meaning after a success.
    fn failed_runs(&self, cron_job: &'a Value, subject: &ObjectRef) -> Option<Draft> {
        let mut runs: Vec<(Option<Timestamp>, &Value, &Value, bool)> = self
            .snapshot
            .controlled_by(cron_job)
            .iter()
            .filter_map(|job| {
                let (condition, is_success) = end(job)?;
                let started = time(&job["metadata"]["creationTimestamp"]);
                Some((started, *job, condition, is_success))
            })
            .collect();
        runs.sort_by_key(|(started, ..)| std::cmp::Reverse(*started));
        let failed: Vec<_> = runs
            .iter()
            .take_while(|(.., is_success)| !is_success)
            .collect();
        let (_, last, condition, _) = failed.first()?;
        let predicate = match failed.len() {
            1 => "failed in its last run".to_owned(),
            many => format!("failed in its last {many} runs"),
        };
        let draft = self
            .failed_job(last, subject.clone(), condition, &predicate)
            .step("After the correction, run the CronJob now to test it.")
            .affects(failed.iter().filter_map(|(_, job, ..)| ObjectRef::of(job)));
        Some(draft)
    }

    fn failed_job(
        &self,
        job: &'a Value,
        subject: ObjectRef,
        condition: &Value,
        predicate: &str,
    ) -> Draft {
        let last_pod = self
            .snapshot
            .controlled_by(job)
            .iter()
            .filter(|pod| pod["status"]["phase"] == "Failed")
            .max_by_key(|pod| time(&pod["metadata"]["creationTimestamp"]));
        let failure = last_pod.and_then(|pod| Some((*pod, failed_container(pod)?)));
        let failed_pods = status_number(job, "failed");
        let reason = text(&condition["reason"]);
        let fact = match reason {
            "BackoffLimitExceeded" if failed_pods > 0 => format!(
                "The Job gave up after {}.",
                count(failed_pods, "failed attempt")
            ),
            "BackoffLimitExceeded" => "The Job gave up after its last failed attempt.".to_owned(),
            "DeadlineExceeded" => {
                let limit = job["spec"]["activeDeadlineSeconds"]
                    .as_i64()
                    .map(|seconds| {
                        let limit = jiff::SignedDuration::from_secs(seconds);
                        format!(" of {} (`activeDeadlineSeconds`)", long_duration(limit))
                    });
                format!(
                    "The Job ran longer than its time limit{}, so Kubernetes stopped it.",
                    limit.unwrap_or_default()
                )
            }
            "PodFailurePolicy" => format!(
                "A rule in `podFailurePolicy` ended the Job: {}.",
                quote(text(&condition["message"]))
            ),
            "FailedIndexes" | "MaxFailedIndexesExceeded" => format!(
                "The Job did not complete all of its parts. The failed parts have the indexes `{}`.",
                text(&job["status"]["failedIndexes"])
            ),
            _ => format!(
                "Kubernetes reports: {}.",
                quote(text(&condition["message"]))
            ),
        };
        let draft = |explanation: String| {
            Draft::new(
                Problem::FailedJob,
                Severity::Critical,
                subject,
                predicate,
                explanation,
            )
            .since(time(&condition["lastTransitionTime"]))
            .condition(job, condition)
        };
        // After the time limit, the exit code shows only that Kubernetes stopped the
        // program.
        if reason == "DeadlineExceeded" {
            return draft(fact)
                .step("Read the log to find out why the work takes so long.")
                .step("If the work needs more time, raise `activeDeadlineSeconds`.")
                .logs(failure.and_then(|(pod, (container, _))| final_log(pod, &container)));
        }
        let Some((pod, (container, terminated))) = failure else {
            return draft(fact)
                .step("Check the events of the Job. Its pods do not exist anymore.")
                .affects(last_pod.and_then(|pod| ObjectRef::of(pod)));
        };
        let is_out_of_memory = terminated["reason"] == "OOMKilled";
        let exit = explain_exit(terminated);
        let detail = if is_out_of_memory {
            "The last pod used more memory than it may, so the system ended it (OOMKilled)."
        } else {
            &exit.fact
        };
        let steps: Vec<String> = if is_out_of_memory {
            vec!["Raise `resources.limits.memory` of the container.".to_owned()]
        } else {
            exit.steps.into_iter().take(2).collect()
        };
        draft(format!("{fact} {detail}"))
            .steps(steps)
            .affects(ObjectRef::of(pod))
            .logs(exit.has_log.then(|| final_log(pod, &container)).flatten())
            .field(
                pod,
                container.status_path("state.terminated.exitCode"),
                &terminated["exitCode"],
            )
            .field(
                pod,
                container.status_path("state.terminated.reason"),
                &terminated["reason"],
            )
    }

    /// Reports a CronJob that cannot start its Jobs.
    fn broken_schedule(&self, cron_job: &'a Value, subject: ObjectRef) -> Option<Draft> {
        let spec = &cron_job["spec"];
        let last_run = time(&cron_job["status"]["lastScheduleTime"]);
        let event = self
            .snapshot
            .events(cron_job)
            .filter(|event| !self.is_older(event.last_seen, RECENT))
            .find(|event| match event.reason {
                // The event stays after a correction, but it names the old value.
                "UnParseableCronJobSchedule" | "UnparseableSchedule" | "InvalidSchedule" => {
                    names_value(event.message, text(&spec["schedule"]))
                }
                "UnknownTimeZone" => names_value(event.message, text(&spec["timeZone"])),
                // A later run shows that the problem is over.
                "MissSchedule" | "FailedCreate" => last_run
                    .zip(event.last_seen)
                    .is_none_or(|(run, seen)| run < seen),
                _ => false,
            })?;
        let draft = |severity, predicate: &str, explanation: String, step: &str| {
            Draft::new(
                Problem::Schedule,
                severity,
                subject.clone(),
                predicate,
                explanation,
            )
            .cause(predicate)
            .step(step)
        };
        let draft = match event.reason {
            "UnknownTimeZone" => draft(
                Severity::Critical,
                "never runs: its time zone is unknown",
                format!(
                    "The cluster does not know the time zone `{}`, so it starts no Jobs.",
                    text(&spec["timeZone"])
                ),
                "Set `timeZone` to a name such as `Asia/Tokyo` or `Etc/UTC`.",
            )
            .field(cron_job, "spec.timeZone", &spec["timeZone"]),
            "MissSchedule" => draft(
                Severity::Warning,
                "missed a run",
                "The cluster could not start a Job within the time limit in \
                 `startingDeadlineSeconds`."
                    .to_owned(),
                "Raise `startingDeadlineSeconds`, and check whether the previous run took too long.",
            ),
            "FailedCreate" => draft(
                Severity::Critical,
                "cannot start its Job",
                format!("The cluster rejected the Job: {}.", quote(event.message)),
                "Change `jobTemplate` as the message says.",
            ),
            _ => draft(
                Severity::Critical,
                "never runs: its schedule is not valid",
                format!(
                    "The cluster cannot read the schedule `{}`, so it starts no Jobs.",
                    text(&spec["schedule"])
                ),
                "Write five fields: minute, hour, day of the month, month, and day of the week.",
            )
            .field(cron_job, "spec.schedule", &spec["schedule"]),
        };
        Some(draft.event(cron_job, Some(event)))
    }
}
