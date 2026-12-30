//! The commands for one or more selected objects.

use gpui_kit::{
    App, Entity, SharedString, Window,
    component::menu::{PopupMenu, PopupMenuItem},
};
use wheelhouse_core::{Action, ObjectRef, ResourceType};

use super::{
    dialogs::review::{self, Question},
    elements::copy,
    notices,
    palette::{self, Entry},
};
use crate::{
    assets::IconName,
    format,
    model::{
        ClusterModel, Destination, DetailTab, KindId,
        kinds::{has_contents, has_logs, has_ports},
        proposal::Proposals,
    },
};

/// A command for the selected objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectCommand {
    ShowDetails,
    ShowLogs,
    OpenShell,
    ForwardPort,
    ShowYaml,
    CopyName,
    Compare,
    Restart,
    Scale,
    RollBack,
    RunNow,
    RunAgain,
    Pause,
    Continue,
    Cordon,
    Uncordon,
    Drain,
    AddValue,
    Delete,
}

impl ObjectCommand {
    pub fn label(self) -> &'static str {
        match self {
            Self::ShowDetails => "Show the details",
            Self::ShowLogs => "Show the logs",
            Self::OpenShell => "Open a shell…",
            Self::ForwardPort => "Forward a port…",
            Self::ShowYaml => "Show the YAML",
            Self::CopyName => "Copy the name",
            Self::Compare => "Compare…",
            Self::Restart => "Restart…",
            Self::Scale => "Scale…",
            Self::RollBack => "Roll back…",
            Self::RunNow => "Run now…",
            Self::RunAgain => "Run again…",
            Self::Pause => "Pause…",
            Self::Continue => "Continue…",
            Self::Cordon => "Cordon…",
            Self::Uncordon => "Uncordon…",
            Self::Drain => "Drain…",
            Self::AddValue => "Add a value…",
            Self::Delete => "Delete…",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::ShowDetails => IconName::PanelRight,
            Self::ShowLogs => IconName::ScrollText,
            Self::OpenShell => IconName::SquareTerminal,
            Self::ForwardPort => IconName::Plug,
            Self::ShowYaml => IconName::FileCode,
            Self::CopyName => IconName::Copy,
            Self::Compare => IconName::Columns2,
            Self::Restart | Self::RunAgain => IconName::RefreshCw,
            Self::Scale => IconName::Layers,
            Self::RollBack => IconName::Undo2,
            Self::RunNow | Self::Continue => IconName::Play,
            Self::Pause => IconName::Pause,
            Self::Cordon => IconName::Lock,
            Self::Uncordon => IconName::LockOpen,
            Self::Drain => IconName::ArrowDown,
            Self::AddValue => IconName::Plus,
            Self::Delete => IconName::Trash,
        }
    }

    /// Returns the commands that change the objects of a type. The first two are the
    /// most useful ones.
    fn changes(object: &ObjectRef, model: &ClusterModel) -> Vec<Self> {
        let id = KindId::of(&object.resource);
        let known = model.object(&id, &object.key);
        let is_set = |pointer: &str| {
            known
                .and_then(|object| object.json().pointer(pointer))
                .is_some_and(|value| value == true)
        };
        match (id.group.as_str(), id.kind.as_str()) {
            ("apps", "Deployment" | "StatefulSet") => {
                vec![Self::Restart, Self::Scale, Self::RollBack]
            }
            ("apps", "DaemonSet") => vec![Self::Restart, Self::RollBack],
            ("apps", "ReplicaSet") => vec![Self::Scale],
            ("batch", "CronJob") if is_set("/spec/suspend") => vec![Self::RunNow, Self::Continue],
            ("batch", "CronJob") => vec![Self::RunNow, Self::Pause],
            ("batch", "Job") => vec![Self::RunAgain],
            ("", "Node") if is_set("/spec/unschedulable") => vec![Self::Uncordon, Self::Drain],
            ("", "Node") => vec![Self::Cordon, Self::Drain],
            ("", "ConfigMap" | "Secret") => vec![Self::AddValue],
            _ => Vec::new(),
        }
    }

    /// Returns the commands that make sense for the objects, in groups.
    fn of(objects: &[ObjectRef], model: &ClusterModel) -> Vec<Vec<Self>> {
        let Some(first) = objects.first() else {
            return Vec::new();
        };
        let can_delete = model
            .resource(&KindId::of(&first.resource))
            .is_none_or(|resource| resource.supports("delete"));
        let delete = if can_delete {
            vec![Self::Delete]
        } else {
            Vec::new()
        };
        let [object] = objects else {
            return vec![vec![Self::CopyName], delete];
        };
        let resource = &object.resource;
        let mut show = vec![Self::ShowDetails];
        if has_logs(resource) {
            show.push(Self::ShowLogs);
        }
        if resource.kind == "Pod" && resource.group.is_empty() {
            show.push(Self::OpenShell);
        }
        if has_ports(resource) {
            show.push(Self::ForwardPort);
        }
        show.extend([Self::ShowYaml, Self::CopyName, Self::Compare]);
        vec![show, Self::changes(object, model), delete]
            .into_iter()
            .filter(|group| !group.is_empty())
            .collect()
    }

    /// Returns the two most useful commands for the header of the details.
    pub fn main(object: &ObjectRef, model: &ClusterModel) -> Vec<Self> {
        let mut commands = Self::changes(object, model);
        if has_ports(&object.resource) {
            commands.push(Self::ForwardPort);
        }
        commands.push(Self::Delete);
        commands.truncate(2);
        commands
    }

    /// Returns the reason why the user cannot perform the command.
    pub fn obstacle(
        self,
        objects: &[ObjectRef],
        model: &ClusterModel,
        cx: &App,
    ) -> Option<SharedString> {
        let object = objects.first()?;
        let this = |verb: &str| Action::new(verb, object.resource.clone());
        let jobs = || ResourceType::namespaced("batch", "v1", "Job", "jobs");
        let action = match self {
            Self::ShowDetails
            | Self::ShowLogs
            | Self::OpenShell
            | Self::ShowYaml
            | Self::CopyName
            | Self::Compare => return None,
            // The port changes nothing, so a protected cluster allows it.
            Self::ForwardPort => {
                let action = Action::new("create", ResourceType::pods()).on("portforward");
                return model.refusal_of(&action, object.namespace());
            }
            Self::Scale => this("patch").on("scale"),
            Self::RunNow | Self::RunAgain => Action::new("create", jobs()),
            Self::Drain => Action::new("create", ResourceType::pods()).on("eviction"),
            Self::Delete => this("delete"),
            Self::Restart
            | Self::RollBack
            | Self::Pause
            | Self::Continue
            | Self::Cordon
            | Self::Uncordon
            | Self::AddValue => this("patch"),
        };
        // The dialog can ask for one name, so it protects only one object.
        let is_many = self == Self::Delete && objects.len() > 1 && has_contents(&object.resource);
        model
            .obstacle(&action, object.namespace(), cx)
            .or_else(|| is_many.then(|| only_one(&object.resource)))
    }

    /// Performs the command, or asks the user about it.
    pub fn run(
        self,
        model: &Entity<ClusterModel>,
        objects: &[ObjectRef],
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(object) = objects.first() else {
            return;
        };
        let destination = |tab: DetailTab| Destination::Object(object.clone(), tab);
        let destination = match self {
            Self::ShowDetails => destination(DetailTab::Overview),
            Self::ShowLogs => destination(DetailTab::Logs),
            Self::OpenShell => destination(DetailTab::Shell),
            Self::ShowYaml => destination(DetailTab::Yaml),
            Self::ForwardPort => Destination::Port(object.clone()),
            Self::Compare => Destination::Comparison(Some(object.clone())),
            Self::CopyName => {
                let names: Vec<&str> = objects.iter().map(ObjectRef::name).collect();
                copy(names.join("\n"), "the name", window, cx);
                return;
            }
            _ => {
                match self.obstacle(objects, model.read(cx), cx) {
                    Some(reason) => notices::refuse(reason, window, cx),
                    None => self.ask(model, object, objects, window, cx),
                }
                return;
            }
        };
        model.update(cx, |model, cx| model.show(destination, cx));
    }

    /// Shows the dialog of a change.
    fn ask(
        self,
        model: &Entity<ClusterModel>,
        object: &ObjectRef,
        objects: &[ObjectRef],
        window: &mut Window,
        cx: &mut App,
    ) {
        let question = match self {
            Self::Scale => {
                let known = model
                    .read(cx)
                    .object(&KindId::of(&object.resource), &object.key);
                let replicas = known.and_then(|object| object.json()["spec"]["replicas"].as_u64());
                // Kubernetes starts one pod without a number.
                let replicas = replicas
                    .and_then(|count| count.try_into().ok())
                    .unwrap_or(1);
                Question::scale(object.clone(), replicas, window, cx)
            }
            Self::RollBack => Question::roll_back(object.clone()),
            Self::Drain => Question::drain(object.name()),
            Self::AddValue => Question::key(object.clone(), None, window, cx),
            _ => {
                let model = model.read(cx);
                let proposals = Proposals::new(model);
                let proposal = match self {
                    Self::Restart => proposals.restart(object),
                    Self::RunNow => proposals.trigger(object),
                    Self::RunAgain => proposals.rerun(object),
                    Self::Pause => proposals.set_suspended(object, true),
                    Self::Continue => proposals.set_suspended(object, false),
                    Self::Cordon => proposals.set_schedulable(object.name(), false),
                    Self::Uncordon => proposals.set_schedulable(object.name(), true),
                    _ => proposals.delete(objects),
                };
                Question::Ready(Box::new(proposal))
            }
        };
        review::ask(model, question, window, cx);
    }
}

/// Explains why the app does not delete several objects of a type.
fn only_one(resource: &ResourceType) -> SharedString {
    let kind = &resource.kind;
    format!("Delete only one {kind} at a time, because all its objects disappear with it.").into()
}

/// Returns the name of the objects in a title, such as "api" or "3 Pods".
pub fn describe(objects: &[ObjectRef]) -> SharedString {
    match objects {
        [] => SharedString::default(),
        [object] => object.name().to_owned().into(),
        [first, ..] => format::count(objects.len(), &first.resource.kind).into(),
    }
}

/// Adds the commands to a context menu. The end of the menu explains why some commands
/// are not available.
pub fn menu(
    menu: PopupMenu,
    model: &Entity<ClusterModel>,
    objects: &[ObjectRef],
    cx: &App,
) -> PopupMenu {
    let cluster = model.read(cx);
    let groups = ObjectCommand::of(objects, cluster);
    let mut reasons: Vec<SharedString> = Vec::new();
    for command in groups.iter().flatten() {
        let reason = command.obstacle(objects, cluster, cx);
        reasons.extend(reason.filter(|reason| !reasons.contains(reason)));
    }
    let menu = groups
        .into_iter()
        .enumerate()
        .fold(menu, |menu, (index, group)| {
            let menu = if index > 0 { menu.separator() } else { menu };
            group.into_iter().fold(menu, |menu, command| {
                let (model, objects) = (model.clone(), objects.to_vec());
                let is_disabled = command.obstacle(&objects, cluster, cx).is_some();
                let item = PopupMenuItem::new(command.label())
                    .icon(command.icon())
                    .disabled(is_disabled);
                let item = if command == ObjectCommand::Delete {
                    item.danger()
                } else {
                    item
                };
                menu.item(
                    item.on_click(move |_, window, cx| command.run(&model, &objects, window, cx)),
                )
            })
        });
    if reasons.is_empty() {
        return menu;
    }
    reasons.into_iter().fold(menu.separator(), PopupMenu::label)
}

/// Shows the commands in a list with a search field.
pub fn choose(
    model: &Entity<ClusterModel>,
    objects: &[ObjectRef],
    window: &mut Window,
    cx: &mut App,
) {
    if objects.is_empty() {
        return;
    }
    let title = describe(objects);
    let commands: Vec<ObjectCommand> = {
        let cluster = model.read(cx);
        let commands = ObjectCommand::of(objects, cluster).into_iter().flatten();
        let is_possible =
            |command: &ObjectCommand| command.obstacle(objects, cluster, cx).is_none();
        commands.filter(is_possible).collect()
    };
    let entries = commands.into_iter().map(|command| {
        let (model, objects) = (model.clone(), objects.to_vec());
        Entry::call(
            title.clone(),
            command.icon(),
            command.label(),
            move |window, cx| {
                command.run(&model, &objects, window, cx);
            },
        )
    });
    palette::open(
        format!("Commands for {title}"),
        entries.collect(),
        window,
        cx,
    );
}
