//! The texts that VoiceOver reads.

use super::*;

impl TestApp<'_> {
    /// Returns the names, the values, and the descriptions that VoiceOver reads.
    fn spoken(&mut self) -> Vec<String> {
        VisualTestContext::from_window(self.window, self.cx).simulate_accessibility_activation();
        let tree = self
            .cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.debug_a11y_tree_json().unwrap()
            })
            .unwrap();
        let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
        let nodes = tree["nodes"].as_object().unwrap().values();
        nodes
            .flat_map(|node| {
                ["label", "value", "description"].map(|key| node["aria"][key].as_str())
            })
            .flatten()
            .map(str::to_owned)
            .collect()
    }

    /// Checks that VoiceOver reads each of the complete texts.
    fn expect_spoken(&mut self, texts: &[&str]) {
        let spoken = self.spoken();
        for text in texts {
            assert!(
                spoken.iter().any(|spoken| spoken == text),
                "VoiceOver does not read {text:?}: {spoken:#?}"
            );
        }
    }
}

#[gpui_kit::test]
fn voiceover_reads_the_pages_of_a_cluster(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.expect_spoken(&[
        "Connect to production",
        "https://k8s.eu-west.example.com, Signs in with aws, Protected, Not used yet",
    ]);
    app.open("staging");
    // The description of a title is the meaning of its icon.
    app.expect_spoken(&[
        "3 Broken now",
        "api keeps crashing with exit code 1",
        "Broken now",
        "Read the last lines of the log.",
        "What the cluster reports (4)",
        "Collapsed",
    ]);
    // VoiceOver does not read the header of a column, so each value names its place.
    app.show(Destination::Comparison(None));
    app.click("start-comparison");
    app.expect_spoken(&[
        "api, 6 fields",
        "spec.replicas",
        "staging, shop: 2",
        "production, shop: 4",
    ]);
}

#[gpui_kit::test]
fn voiceover_reads_the_details_of_an_object(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    let pod = app.pod("web");
    app.show_tab(pod.clone(), DetailTab::Overview);
    app.expect_spoken(&[
        pod.name(),
        "Address",
        "10.42.6.90",
        "request 100m, limit 500m",
        "LOG_LEVEL=info",
        "PodScheduled",
        "Labels, 1",
    ]);
    // A graph is one element. Its description is the text below the line.
    app.wait(Duration::from_secs(31));
    app.wait(Duration::from_secs(31));
    app.show_tab(app.object("Node", "node-a"), DetailTab::Overview);
    app.expect_spoken(&["CPU", "1.35 now, 1.15 to 1.35 in 1 minute"]);
}

#[gpui_kit::test]
fn voiceover_reads_the_visible_lines_of_a_log(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.open("staging");
    app.show_tab(app.object("Deployment", "api"), DetailTab::Logs);
    let line = r#"{"level":"info","msg":"reading settings","path":"/etc/settings"}"#;
    app.expect_spoken(&[line]);
    // The end of the description is the time, which each run changes.
    let pod = app.pod("api");
    let pod = pod.name().rsplit('-').next().unwrap();
    let starts = [
        format!("Collapsed, {pod}, "),
        format!("Collapsed, Warning, {pod}, "),
        format!("Collapsed, Error, {pod}, "),
    ];
    let spoken = app.spoken();
    for start in starts {
        let is_spoken = spoken.iter().any(|spoken| spoken.starts_with(&start));
        assert!(is_spoken, "VoiceOver does not read {start:?}: {spoken:#?}");
    }
    app.click(("line", 1_usize));
    app.expect_spoken(&[r#""msg": "reading settings","#]);
}

#[gpui_kit::test]
fn voiceover_reads_the_rows_of_the_palette_and_the_settings(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.press("cmd-k");
    // The first row also names the group.
    app.expect_spoken(&[
        "Contexts, staging, https://192.168.4.10:6443",
        "Commands, All contexts, ⌘T",
        "Settings, ⌘,",
    ]);
    app.press("escape");
    app.press("cmd-,");
    app.expect_spoken(&[
        "Text size",
        "100%",
        "Latest lines of a log",
        "Up to 64 MiB of memory for each log.",
    ]);
    // The titles of the groups have no nodes. The list of the pages contains the same texts.
    app.click_name("Connections");
    app.expect_spoken(&["Connections", "Kubeconfig files", "Contexts"]);
}
