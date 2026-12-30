use std::{io::BufRead as _, io::BufReader, time::Instant};

use super::*;
use crate::{
    DebugOptions, Error, LogQuery, LogUpdate, ShellEvent, ShellOptions, Updates, WindowSize,
    testing::next,
};

/// Creates a pod that runs at once.
fn start_pod(test: &TestCluster, name: &str) -> ObjectRef {
    test.apply(&format!(
        "apiVersion: v1\nkind: Pod\nmetadata: {{name: {name}, labels: {{app: web}}}}\n\
         spec:\n  containers:\n  - {{name: main, image: 'example.com/web:1', \
         ports: [{{name: http, containerPort: 80}}]}}\n"
    ));
    test.kubectl(&["wait", "--for=condition=Ready", &format!("pod/{name}")]);
    test.reference(ResourceType::pods(), name)
}

/// The file behind the log of a simulated container.
struct LogFile {
    path: PathBuf,
}

impl LogFile {
    fn new(test: &TestCluster, pod: &str) -> Self {
        // The simulated kubelet reads a log again after any change in its folder.
        let folder = test.folder.path().join(format!("logs-{pod}"));
        fs::create_dir(&folder).unwrap();
        let path = folder.join("log");
        fs::write(&path, "").unwrap();
        test.apply(&format!(
            "apiVersion: kwok.x-k8s.io/v1alpha1\nkind: Logs\nmetadata: {{name: {pod}}}\n\
             spec: {{logs: [{{logsFile: '{}', previousLogsFile: '{0}', follow: true}}]}}\n",
            path.display()
        ));
        Self { path }
    }

    /// Writes lines like a container. The numbers are seconds.
    fn write(&self, lines: impl IntoIterator<Item = u32>) {
        let lines = lines.into_iter().map(|line| {
            let (minute, second) = (line / 60, line % 60);
            format!("2026-01-01T00:{minute:02}:{second:02}.5Z stdout F line {line}\n")
        });
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&self.path)
            .unwrap();
        file.write_all(lines.collect::<String>().as_bytes())
            .unwrap();
    }
}

/// Collects the texts of the next lines.
fn read_lines(updates: &mut Updates<LogUpdate>, count: usize) -> Vec<String> {
    let mut lines = Vec::new();
    while lines.len() < count {
        match next(updates) {
            Some(LogUpdate::Lines(new)) => lines.extend(new.into_iter().map(|line| line.text)),
            Some(LogUpdate::Failed { error, .. }) => println!("{error}"),
            None => break,
        }
    }
    lines
}

fn expected(lines: impl IntoIterator<Item = u32>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| format!("line {line}"))
        .collect()
}

fn service(test: &TestCluster) -> ObjectRef {
    test.apply(
        "apiVersion: v1\nkind: Service\nmetadata: {name: web}\n\
         spec: {selector: {app: web}, ports: [{port: 8000, targetPort: http}]}\n",
    );
    test.reference(
        ResourceType::namespaced("", "v1", "Service", "services"),
        "web",
    )
}

#[test]
#[ignore = "needs a disposable cluster"]
fn the_logs_of_all_pods_arrive_in_order() {
    let test = TestCluster::new("logs");
    let cluster = test.connect();
    let service = service(&test);
    for (pod, remainder) in [("a", 0), ("b", 1), ("c", 2)] {
        LogFile::new(&test, pod).write((0..3000).filter(|line| line % 3 == remainder));
        start_pod(&test, pod);
    }
    let mut updates = cluster.logs(&service, &LogQuery::default());
    assert_eq!(read_lines(&mut updates, 4000), expected(0..3000));
    assert_eq!(next(&mut updates), None);

    let time = |minute: u32| Some(format!("2026-01-01T00:{minute:02}:00Z").parse().unwrap());
    let query = LogQuery {
        since: time(10),
        until: time(11),
        ..LogQuery::default()
    };
    let mut updates = cluster.logs(&service, &query);
    assert_eq!(read_lines(&mut updates, 4000), expected(600..660));
    let query = LogQuery {
        tail: Some(2),
        ..LogQuery::default()
    };
    let mut updates = cluster.logs(&service, &query);
    assert_eq!(read_lines(&mut updates, 4000), expected(2994..3000));
    let missing = test.reference(ResourceType::pods(), "missing");
    // A missing pod has no logs, but a missing deployment is an error.
    assert_eq!(next(&mut cluster.logs(&missing, &query)), None);
    let deployments = ResourceType::namespaced("apps", "v1", "Deployment", "deployments");
    let missing = test.reference(deployments, "missing");
    assert!(matches!(
        next(&mut cluster.logs(&missing, &query)),
        Some(LogUpdate::Failed {
            source: None,
            error: Error::NotFound(_)
        })
    ));
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_followed_log_survives_interruptions_and_new_pods() {
    let test = TestCluster::new("follow");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    let service = service(&test);
    let first = LogFile::new(&test, "a");
    first.write(0..10);
    start_pod(&test, "a");
    let query = LogQuery {
        is_following: true,
        ..LogQuery::default()
    };
    let mut updates = cluster.logs(&service, &query);
    assert_eq!(read_lines(&mut updates, 10), expected(0..10));
    let start = Instant::now();
    first.write(10..12);
    assert_eq!(read_lines(&mut updates, 2), expected(10..12));
    println!("a new line arrives after {:?}", start.elapsed());

    // No line is lost or repeated.
    proxy.block(true);
    proxy.cut();
    first.write(12..20);
    thread::sleep(Duration::from_secs(1));
    proxy.block(false);
    assert_eq!(read_lines(&mut updates, 8), expected(12..20));

    // The view shows a pod that starts later.
    let second = LogFile::new(&test, "b");
    second.write(20..25);
    start_pod(&test, "b");
    assert_eq!(read_lines(&mut updates, 5), expected(20..25));
    test.kubectl(&["delete", "pod", "a"]);
    second.write(25..30);
    assert_eq!(read_lines(&mut updates, 5), expected(25..30));

    // A restart of a container starts a new log.
    fs::write(&second.path, "").unwrap();
    second.write(30..33);
    test.kubectl(&[
        "patch",
        "pod",
        "b",
        "--subresource=status",
        "--type=json",
        "--patch",
        r#"[{"op": "replace", "path": "/status/containerStatuses/0/restartCount", "value": 1}]"#,
    ]);
    assert_eq!(read_lines(&mut updates, 3), expected(30..33));

    drop(updates);
    eventually("the end of the logs", || {
        (proxy.open().len() <= 2).then_some(())
    });
}

fn read_until_text(events: &mut Updates<ShellEvent>, text: &str) -> String {
    let mut output = String::new();
    while !output.contains(text) {
        match next(events) {
            Some(ShellEvent::Output(bytes)) => output += &String::from_utf8_lossy(&bytes),
            other => panic!("{other:?} after {output:?}"),
        }
    }
    output
}

fn read_end(events: &mut Updates<ShellEvent>) -> Result<i32, Error> {
    loop {
        if let ShellEvent::Ended(result) = next(events).expect("a shell reports its end") {
            assert_eq!(next(events), None);
            return result;
        }
    }
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_shell_has_a_terminal() {
    let test = TestCluster::new("shell");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    let control = Control::default();
    test.apply(
        "apiVersion: kwok.x-k8s.io/v1alpha1\nkind: Exec\nmetadata: {name: a}\n\
         spec: {execs: [{local: {workDir: /, envs: [{name: PATH, value: '/usr/bin:/bin'}]}}]}\n",
    );
    let pod = start_pod(&test, "a");
    let (shell, mut events) = cluster
        .shell(&pod, &ShellOptions::default(), &control)
        .unwrap();
    shell.write("echo sum-$((40 + 2)) $TERM\n");
    read_until_text(&mut events, "sum-42 xterm-256color");
    shell.write("stty size\n");
    read_until_text(&mut events, "24 80");
    shell.resize(WindowSize {
        columns: 132,
        rows: 43,
    });
    shell.write("sleep 0.2; stty size\n");
    read_until_text(&mut events, "43 132");
    // A large output does not block the input.
    shell.write("head -c 3000000 /dev/zero | tr '\\0' x; echo; echo done-$((1 + 1))\n");
    assert!(read_until_text(&mut events, "done-2").len() >= 3_000_000);
    // The simulated node does not report other exit codes in the usual form.
    shell.write("exit 0\n");
    assert_eq!(read_end(&mut events), Ok(0));

    let options = ShellOptions {
        command: vec!["/bin/cat".to_owned()],
        ..ShellOptions::default()
    };
    let (shell, events) = cluster.shell(&pod, &options, &control).unwrap();
    let before = proxy.open().len();
    drop(events);
    eventually("the end of the shell", || {
        (proxy.open().len() < before).then_some(())
    });
    shell.write("a closed shell ignores the input");

    let (_shell, mut events) = cluster.shell(&pod, &options, &control).unwrap();
    proxy.cut();
    assert!(matches!(
        read_end(&mut events),
        Err(Error::Unreachable { .. })
    ));
    let options = ShellOptions {
        container: Some("missing".to_owned()),
        ..options
    };
    let error = cluster.shell(&pod, &options, &control).unwrap_err();
    assert!(error.to_string().contains("missing"), "{error}");
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_temporary_container_joins_a_pod() {
    let test = TestCluster::new("debug");
    let cluster = test.connect();
    let path = test.folder.path().join("attach.log");
    let mut file = fs::File::create(&path).unwrap();
    test.apply(&format!(
        "apiVersion: kwok.x-k8s.io/v1alpha1\nkind: Attach\nmetadata: {{name: a}}\n\
         spec: {{attaches: [{{logsFile: '{}'}}]}}\n",
        path.display()
    ));
    let pod = start_pod(&test, "a");
    let options = DebugOptions {
        image: "busybox".to_owned(),
        target: Some("main".to_owned()),
        command: Vec::new(),
        size: WindowSize::default(),
    };
    thread::scope(|scope| {
        scope.spawn(|| {
            // The simulated node does not start temporary containers.
            let name = eventually("the container", || {
                let pod = test.get("pod/a");
                let container = &pod["spec"]["ephemeralContainers"][0];
                assert!(container.is_null() || container["targetContainerName"] == "main");
                container["name"].as_str().map(str::to_owned)
            });
            let status = format!(
                r#"{{"status": {{"ephemeralContainerStatuses": [{{"name": "{name}",
                "image": "busybox", "imageID": "", "ready": false, "restartCount": 0,
                "state": {{"running": {{"startedAt": "2026-01-01T00:00:00Z"}}}}}}]}}}}"#
            );
            let patch = [
                "patch",
                "pod",
                "a",
                "--subresource=status",
                "--patch",
                &status,
            ];
            test.kubectl(&patch);
            // The simulated program prints only while somebody is connected.
            for _ in 0..50 {
                writeln!(file, "2026-01-01T00:00:00Z stdout F welcome").unwrap();
                thread::sleep(Duration::from_millis(50));
            }
        });
        let (_shell, mut events) = cluster
            .debug_shell(&pod, &options, &Control::default())
            .unwrap();
        read_until_text(&mut events, "welcome");
    });
}

/// A server with one answer for each line. It answers after a pause.
fn start_line_server(name: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            thread::spawn(move || {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                for line in lines.map_while(Result::ok) {
                    thread::sleep(Duration::from_millis(300));
                    if writeln!(stream, "{name} {line}").is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

fn ask(address: SocketAddr, question: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    writeln!(stream, "{question}").unwrap();
    // Some programs close their sending direction before the answer.
    stream.shutdown(Shutdown::Write).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).unwrap();
    answer.trim().to_owned()
}

fn simulate_port(test: &TestCluster, pod: &str, port: u16) {
    test.apply(&format!(
        "apiVersion: kwok.x-k8s.io/v1alpha1\nkind: PortForward\nmetadata: {{name: {pod}}}\n\
         spec: {{forwards: [{{ports: [80], target: {{address: 127.0.0.1, port: {port}}}}}]}}\n"
    ));
}

#[test]
#[ignore = "needs a disposable cluster"]
fn a_forwarded_port_follows_the_pods() {
    let test = TestCluster::new("forward");
    let proxy = Proxy::new(&test.context.server);
    let cluster = test.connect_through(&test.through(&proxy));
    let control = Control::default();
    let service = service(&test);
    simulate_port(&test, "a", start_line_server("first"));
    simulate_port(&test, "b", start_line_server("second"));
    let first = start_pod(&test, "a");
    let (address, mut updates) = cluster.forward(&service, 8000, None, &control).unwrap();
    let mut wait = |what: &str, check: &dyn Fn(&crate::ForwardStatus) -> bool| loop {
        let status = next(&mut updates).unwrap();
        if check(&status) {
            return status;
        }
        assert!(status.connections < 10, "{what}: {status:?}");
    };
    wait("the first pod", &|status| {
        status.pod.as_deref() == Some("a")
    });
    assert!(address.ip().is_loopback());
    assert_eq!(ask(address, "hello"), "first hello");
    let status = wait("the end", &|status| {
        status.connections == 0 && status.received > 0
    });
    assert_eq!((status.sent, status.received), (6, 12));

    let used = cluster.forward(&first, 80, Some(address.port()), &control);
    let error = used.unwrap_err().to_string();
    assert!(error.contains("Another program uses the port"), "{error}");

    // A connection during the replacement waits for the next pod.
    let mut open = TcpStream::connect(address).unwrap();
    writeln!(open, "stay").unwrap();
    let mut answer = String::new();
    let mut open = BufReader::new(open);
    open.read_line(&mut answer).unwrap();
    assert_eq!(answer, "first stay\n");
    test.kubectl(&["delete", "pod", "a", "--now"]);
    wait("the end of the first pod", &|status| status.pod.is_none());
    answer.clear();
    assert_eq!(open.read_line(&mut answer).unwrap(), 0);
    let waiting = thread::spawn(move || ask(address, "again"));
    let second = start_pod(&test, "b");
    assert_eq!(waiting.join().unwrap(), "second again");

    // The port works again after an interruption of the network.
    proxy.cut();
    assert_eq!(ask(address, "more"), "second more");
    let (closed, mut problems) = cluster.forward(&second, 81, None, &control).unwrap();
    assert_eq!(ask(closed, "nobody"), "");
    let problem = loop {
        if let Some(problem) = next(&mut problems).unwrap().problem {
            break problem;
        }
    };
    assert!(problem.to_string().contains("81"), "{problem}");

    drop((updates, problems));
    eventually("the end of the port", || {
        (TcpStream::connect(address).is_err() && proxy.open().len() <= 2).then_some(())
    });
}
