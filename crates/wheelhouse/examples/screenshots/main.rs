//! Renders the window with an invented cluster and saves the images.
//!
//! The example uses the headless renderer of GPUI, so it needs no permission to
//! record the screen. The images contain no data of this Mac, and the
//! example connects to no cluster.
//!
//! ```sh
//! cargo run --package wheelhouse --example screenshots -- docs/images
//! ```
//!
//! A name after the folder renders only the scenes whose names contain it. With
//! `--all`, the example also renders the states that the documentation does not
//! show. With `--small`, the window has its smallest size. With `--large`, the window
//! has the largest text.

use std::{fs::File, io::BufWriter, path::Path, sync::Arc, time::Duration};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, ElementId, Entity, HeadlessAppContext,
    KeyUpEvent, Keystroke, Pixels, PlatformInput, Size, Window, WindowAppearance, base::Root, px,
    size, test::TestWindowExt as _,
};
use image::{
    DynamicImage, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use jiff::{SignedDuration, Timestamp};
use wheelhouse::{
    MIN_WINDOW_SIZE, actions,
    assets::Assets,
    engine::{Api as _, Engine as _},
    model::{ClusterModel, Destination, DetailTab},
    settings::{Settings, Values},
    testing::{InventedEngine, resource},
    theme,
    ui::Shell,
};
use wheelhouse_core::{Check, Control, Error, Namespaces, ObjectRef, RemainingPod};

const WINDOW: Size<Pixels> = size(px(1_440.), px(900.));
/// A kubeconfig file that the user added.
const ADDED_FILE: &str =
    "/Users/ada/projects/payments/infrastructure/clusters/europe-west/kubeconfig.yaml";
/// The largest text size in the settings.
const LARGE_TEXT: u8 = 22;
/// The home folder of the user of the invented clusters. It does not exist on this Mac.
const HOME: &str = "/Users/mina";

/// The answer of an API server to an eviction that a disruption budget forbids.
const BLOCKED: &str = "Cannot evict pod as it would violate the pod's disruption budget. The \
                       disruption budget web needs 2 healthy pods and has 2 currently";

/// The time between two measurements of the use of a new installation.
const METRICS_INTERVAL: Duration = Duration::from_secs(30);
/// The measurements for a graph of 20 minutes.
const MEASUREMENTS: usize = 40;

/// Opens the dialog for a new revision of a release, and fills its fields.
fn open_upgrade(scene: &mut Scene) -> Result<()> {
    scene.open("staging")?;
    scene.press("cmd-6 end")?;
    scene.click("upgrade")?;
    scene.input("https://charts.example.com")?;
    scene.press("tab tab cmd-a")?;
    scene.input("2.2.0")?;
    scene.press("tab cmd-a")?;
    scene.input("replicaCount: 5\nservice:\n  type: ClusterIP\n")
}

/// The positions of the tabs of a release.
const MANIFEST: usize = 2;
const HISTORY: usize = 3;

/// Asks for a rollback of a release.
fn ask_to_roll_back(scene: &mut Scene) -> Result<()> {
    scene.open("staging")?;
    scene.press("cmd-6 end")?;
    scene.click(HISTORY)?;
    scene.click(("changes", 3_u32))?;
    scene.click(("roll-back", 3_u32))
}

/// Changes the window before the picture.
type Act = fn(&mut Scene<'_>) -> Result<()>;

/// A window with the invented clusters.
struct Scene<'a> {
    cx: &'a mut HeadlessAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    engine: Arc<InventedEngine>,
    /// Whether the work in the background waits, so a change does not end.
    holds_work: bool,
}

impl Scene<'_> {
    /// Opens the context with this name, and connects to it.
    fn open(&mut self, name: &'static str) -> Result<()> {
        let groups = InventedEngine::default().contexts(&[]);
        let context = groups
            .into_iter()
            .flat_map(|group| group.contexts.unwrap_or_default())
            .find(|context| context.name == name)
            .context("The context exists")?;
        let shell = self.shell.clone();
        self.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.open(&context, window, cx));
        })
    }

    fn model(
        &mut self,
        act: impl FnOnce(&mut ClusterModel, &mut Context<ClusterModel>),
    ) -> Result<()> {
        let shell = self.shell.clone();
        self.update(|_, cx| {
            let Some(cluster) = shell.read(cx).cluster().cloned() else {
                return;
            };
            let model = cluster.read(cx).model().clone();
            model.update(cx, act);
        })
    }

    /// Shows a place of the open cluster.
    fn show(&mut self, destination: Destination) -> Result<()> {
        self.model(|model, cx| model.show(destination, cx))
    }

    /// Clicks the element with this identity.
    fn click(&mut self, id: impl Into<ElementId>) -> Result<()> {
        self.update(|window, cx| window.click(id, cx))
    }

    /// Lets the time pass, for the work that waits.
    fn wait(&mut self, time: Duration) {
        self.cx.advance_clock(time);
        self.cx.run_until_parked();
    }

    /// Lets the app measure the use several times.
    fn measure(&mut self) {
        for _ in 0..MEASUREMENTS {
            self.wait(METRICS_INTERVAL);
        }
    }

    /// Types a text into the field with the focus.
    fn input(&mut self, text: &str) -> Result<()> {
        self.update(|window, cx| window.input(text, cx))
    }

    /// Presses keys, such as `cmd-k`.
    fn press(&mut self, keys: &'static str) -> Result<()> {
        for key in keys.split_whitespace() {
            let key = Keystroke::parse(key)?;
            self.update(|window, cx| {
                window.dispatch_keystroke(key.clone(), cx);
                // GPUI clicks the focused element when the key goes up.
                let event = PlatformInput::KeyUp(KeyUpEvent { keystroke: key });
                window.dispatch_event(event, cx);
            })?;
        }
        Ok(())
    }

    fn update(&mut self, act: impl FnOnce(&mut Window, &mut App)) -> Result<()> {
        self.cx.update_window(self.window, |_, window, cx| {
            window.draw(cx).clear(cx);
            act(window, cx);
        })?;
        if !self.holds_work {
            self.cx.run_until_parked();
        }
        Ok(())
    }
}

/// Returns an object in the namespace of the invented shop.
fn object(kind: &str, name: &str) -> ObjectRef {
    ObjectRef::new(resource(kind), Some("shop"), name)
}

/// Returns the first pod of an application.
fn pod(app: &str) -> Result<ObjectRef> {
    let name = InventedEngine::default().staging.pod_name(app);
    Ok(object("Pod", &name.context("The application has a pod")?))
}

/// The pictures of the documentation.
const DOCUMENTED: &[(&str, Act)] = &[
    ("attention", |scene| scene.open("staging")),
    ("pods", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2")?;
        scene.click(("row", 1_usize))
    }),
    ("logs", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2")?;
        scene.show(Destination::Object(
            object("Deployment", "web"),
            DetailTab::Logs,
        ))?;
        scene.click("keep-log")?;
        scene.press("cmd-f")?;
        scene.input("search")?;
        scene.press("alt-cmd-0")
    }),
    ("review-change", |scene| {
        scene.open("staging")?;
        scene.press("cmd-3 down")?;
        scene.press("cmd-down")?;
        scene.input("roll")?;
        scene.press("enter")
    }),
    ("compare", |scene| {
        scene.open("staging")?;
        scene.show(Destination::Comparison(None))?;
        scene.click("start-comparison")
    }),
];

/// Other states that show problems of the layout.
const OTHER: &[(&str, Act)] = &[
    ("other-deployment", |scene| {
        scene.open("staging")?;
        scene.press("cmd-3 down")
    }),
    ("other-scale", |scene| {
        scene.open("staging")?;
        scene.press("cmd-3 down")?;
        scene.click("Scale…")?;
        scene.press("cmd-a")?;
        scene.input("0")?;
        scene.wait(Duration::from_secs(1));
        Ok(())
    }),
    ("other-delete", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2 down shift-down shift-down cmd-backspace")
    }),
    ("other-deleted", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2 down shift-down cmd-backspace")?;
        scene.click("perform")?;
        scene.wait(Duration::from_secs(1));
        Ok(())
    }),
    ("other-create-again", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2 down shift-down cmd-backspace")?;
        scene.click("perform")?;
        scene.wait(Duration::from_secs(1));
        scene.click("create-again")
    }),
    ("other-delete-refused", |scene| {
        scene.open("staging")?;
        let forbidden = Error::Forbidden(
            "deployments.apps \"api\" is forbidden: User \"mina\" cannot delete resource \
             \"deployments\" in API group \"apps\" in the namespace \"shop\""
                .to_owned(),
        );
        let reason = "admission webhook \"policy.example.com\" does not support dry run";
        let staging = &scene.engine.staging;
        staging.answer_check("api", Check::Refused(forbidden));
        staging.answer_check("cart", Check::Unavailable(reason.to_owned()));
        scene.press("cmd-3 down shift-down shift-down cmd-backspace")
    }),
    ("other-drain", |scene| {
        scene.open("staging")?;
        scene.press("cmd-5 down")?;
        scene.click("Drain…")
    }),
    ("other-drain-stopped", |scene| {
        scene.open("staging")?;
        let staging = scene.engine.staging.clone();
        let plan = staging.pods_to_drain("node-a", &Control::default())?;
        let remaining = plan.pods.into_iter().take(3).map(|pod| RemainingPod {
            pod: pod.pod,
            wait_reason: Some(BLOCKED.to_owned()),
        });
        let error = Error::DrainStopped {
            node: "node-a".to_owned(),
            remaining: remaining.collect(),
            error: Box::new(Error::Canceled),
        };
        staging.fail("drain node-a", error);
        scene.press("cmd-5 down")?;
        scene.click("Drain…")?;
        scene.click("perform")?;
        scene.wait(Duration::from_secs(1));
        Ok(())
    }),
    ("other-attempt", |scene| {
        scene.open("staging")?;
        let refused = Error::Invalid("a webhook refuses the deletion".to_owned());
        scene.engine.staging.fail("delete deployment/api", refused);
        scene.press("cmd-3 down shift-down shift-down cmd-backspace")?;
        scene.click("perform")?;
        scene.wait(Duration::from_secs(1));
        Ok(())
    }),
    ("other-server", |scene| {
        let server = "https://10.1.2.3:6443";
        scene.engine.move_context("staging", server);
        // The list still has the earlier server.
        scene.click(("context", 0_usize))
    }),
    ("other-release-problem", |scene| {
        scene.engine.staging.damage_release("search", 2);
        scene.open("staging")?;
        scene.press("cmd-6")?;
        scene.click(("release", 2_usize))?;
        scene.click(HISTORY)
    }),
    ("other-secret", |scene| {
        scene.open("staging")?;
        scene.show(Destination::Object(
            object("Secret", "api-credentials"),
            DetailTab::Overview,
        ))
    }),
    ("other-yaml", |scene| {
        scene.open("staging")?;
        scene.show(Destination::Object(
            object("Deployment", "web"),
            DetailTab::Yaml,
        ))?;
        scene.click("edit-yaml")
    }),
    ("other-relations", |scene| {
        scene.open("staging")?;
        scene.press("cmd-3 down")?;
        scene.show(Destination::Object(
            object("Deployment", "api"),
            DetailTab::Relations,
        ))
    }),
    ("other-log", |scene| {
        scene.open("staging")?;
        scene.show(Destination::CrashLog(pod("api")?, "api".to_owned()))?;
        scene.click(("line", 4_usize))?;
        scene.click(("line", 6_usize))
    }),
    ("other-shell-form", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2")?;
        scene.show(Destination::Object(pod("web")?, DetailTab::Shell))
    }),
    ("other-shell", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2")?;
        scene.show(Destination::Object(pod("web")?, DetailTab::Shell))?;
        scene.click("open-shell")
    }),
    ("other-forward", |scene| {
        scene.open("staging")?;
        scene.show(Destination::Port(object("Service", "web")))
    }),
    ("other-ports", |scene| {
        scene.open("staging")?;
        scene.press("cmd-4")?;
        for service in ["web", "catalog"] {
            scene.show(Destination::Port(object("Service", service)))?;
            scene.press("enter")?;
            scene.wait(Duration::from_secs(1));
        }
        scene.click(("stop-port", 0_usize))
    }),
    ("other-events", |scene| {
        scene.open("staging")?;
        scene.show(Destination::Kind(resource("Event")))?;
        scene.press("home")
    }),
    ("other-pod-events", |scene| {
        scene.open("staging")?;
        scene.press("cmd-2")?;
        scene.show(Destination::Object(pod("api")?, DetailTab::Events))
    }),
    ("other-all-namespaces", |scene| {
        scene.open("staging")?;
        scene.model(|model, cx| model.set_namespaces(Namespaces::All, cx))?;
        scene.press("cmd-3 down")
    }),
    ("other-releases-everywhere", |scene| {
        scene.open("staging")?;
        scene.model(|model, cx| model.set_namespaces(Namespaces::All, cx))?;
        scene.press("cmd-6 down")
    }),
    ("other-node", |scene| {
        scene.open("staging")?;
        scene.press("cmd-5 down")
    }),
    ("other-services", |scene| {
        scene.open("staging")?;
        scene.press("cmd-4 down")
    }),
    ("other-node-use", |scene| {
        scene.open("staging")?;
        scene.measure();
        let node = object("Node", "node-b");
        scene.show(Destination::Object(node, DetailTab::Overview))
    }),
    ("other-pod-use", |scene| {
        scene.open("staging")?;
        scene.measure();
        scene.show(Destination::Object(pod("web")?, DetailTab::Overview))
    }),
    ("other-releases", |scene| {
        scene.open("staging")?;
        scene.press("cmd-6 down down down")
    }),
    ("other-upgrade", |scene| open_upgrade(scene)),
    ("other-upgrade-review", |scene| {
        open_upgrade(scene)?;
        scene.click("review-upgrade")?;
        scene.wait(Duration::from_secs(1));
        Ok(())
    }),
    ("other-stop-rollback", |scene| {
        ask_to_roll_back(scene)?;
        scene.holds_work = true;
        scene.click("perform")?;
        scene.click("cancel-change")
    }),
    ("other-stop-uninstall", |scene| {
        scene.open("staging")?;
        scene.press("cmd-6 end")?;
        scene.click("uninstall")?;
        scene.holds_work = true;
        scene.click("perform")?;
        scene.click("cancel-change")
    }),
    ("other-quit-rollback", |scene| {
        ask_to_roll_back(scene)?;
        scene.holds_work = true;
        scene.click("perform")?;
        let shell = scene.shell.clone();
        scene.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.can_close(window, cx);
            });
        })
    }),
    ("other-sign-in-end", |scene| {
        let end = Timestamp::now() + SignedDuration::from_mins(10);
        scene.engine.staging.end_sign_in_at(end);
        ask_to_roll_back(scene)?;
        scene.click("perform")?;
        scene.wait(Duration::from_secs(1));
        Ok(())
    }),
    ("other-releases-hidden", |scene| {
        scene.engine.staging.forbid("ConfigMap");
        scene.open("staging")?;
        scene.press("cmd-6 down")
    }),
    ("other-manifest", |scene| {
        scene.open("staging")?;
        scene.press("cmd-6 down")?;
        scene.click(MANIFEST)
    }),
    ("other-compare-values", |scene| {
        scene.open("staging")?;
        scene.show(Destination::Comparison(Some(object(
            "ConfigMap",
            "api-settings",
        ))))?;
        scene.click("start-comparison")
    }),
    ("other-history", |scene| {
        scene.open("staging")?;
        scene.press("cmd-6")?;
        scene.click(("release", 1_usize))?;
        scene.click(HISTORY)?;
        scene.click(("changes", 1_u32))
    }),
    ("other-contexts", |_| Ok(())),
    ("other-failed", |scene| scene.open("lab")),
    ("other-commands", |scene| {
        scene.open("staging")?;
        scene.press("cmd-k")
    }),
    ("other-namespaces", |scene| {
        scene.open("staging")?;
        scene.press("shift-cmd-n")
    }),
    ("other-protected", |scene| {
        scene.open("staging")?;
        scene.open("production")?;
        scene.update(|window, cx| {
            window.dispatch_action(Box::new(actions::ToggleProtection), cx);
        })
    }),
    ("other-app-settings", |scene| scene.press("cmd-,")),
    ("other-app-connections", |scene| {
        scene.update(|_, cx| {
            Settings::update(cx, |values| values.files.push(ADDED_FILE.into()));
        })?;
        scene.press("cmd-, tab down enter")
    }),
];

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let folder = arguments.next().context("Pass the folder for the images")?;
    let (options, names): (Vec<_>, Vec<_>) =
        arguments.partition(|argument| argument.starts_with("--"));
    let has = |name: &str| options.iter().any(|option| option == name);
    let has_all = has("--all");
    let size = if has("--small") {
        MIN_WINDOW_SIZE
    } else {
        WINDOW
    };
    let mut values = Values::default();
    if has("--large") {
        values.text_size = LARGE_TEXT;
    }

    // SAFETY: the program has no other threads yet.
    unsafe { std::env::set_var("HOME", HOME) };
    let other = if has_all || !names.is_empty() {
        OTHER
    } else {
        &[]
    };
    let mut count = 0;
    for (name, act) in DOCUMENTED.iter().chain(other) {
        if !names.is_empty() && !names.iter().any(|part| name.contains(part.as_str())) {
            continue;
        }
        for (suffix, appearance) in [
            ("light", WindowAppearance::Light),
            ("dark", WindowAppearance::Dark),
        ] {
            let name = format!("{name}-{suffix}");
            let image = render(appearance, size, values.clone(), *act)
                .with_context(|| format!("Failed to render {name}"))?;
            save(Path::new(&folder), &name, image)?;
            count += 1;
        }
    }
    ensure!(count > 0, "No scene has this name");
    Ok(())
}

/// Opens the window, performs the steps, and returns the image.
fn render(
    appearance: WindowAppearance,
    size: Size<Pixels>,
    values: Values,
    act: Act,
) -> Result<RgbaImage> {
    let text_system = gpui_kit::platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), || {
        gpui_kit::platform::current_headless_renderer()
    });
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::init(cx);
        wheelhouse_terminal::init(cx);
        Settings::temporary(values, cx);
        actions::init(cx);
        cx.set_reduce_motion(true);
    });
    let engine = Arc::new(InventedEngine::default());
    let mut shell = None;
    let window = cx.open_window(size, |window, cx| {
        let view = cx.new(|cx| Shell::new(engine.clone(), window, cx));
        shell = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    cx.run_until_parked();
    // GPUI announces the appearance of a new window, which selects the theme.
    cx.update(|cx| theme::apply(appearance, cx));
    let mut scene = Scene {
        cx: &mut cx,
        window: window.into(),
        shell: shell.context("The window has a content")?,
        engine: engine.clone(),
        holds_work: false,
    };
    act(&mut scene)?;
    // A part of the layout needs the size from the previous drawing.
    for _ in 0..3 {
        scene.update(|_, _| {})?;
    }
    cx.capture_screenshot(window.into())
}

fn save(folder: &Path, name: &str, image: RgbaImage) -> Result<()> {
    let path = folder.join(format!("{name}.png"));
    let file = BufWriter::new(File::create(&path)?);
    // The window is opaque, so the image needs no transparency.
    let image = DynamicImage::from(DynamicImage::from(image).into_rgb8());
    image.write_with_encoder(PngEncoder::new_with_quality(
        file,
        CompressionType::Best,
        FilterType::Adaptive,
    ))?;
    println!("{}", path.display());
    Ok(())
}
