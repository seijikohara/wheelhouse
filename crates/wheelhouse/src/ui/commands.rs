//! The list of all commands and resources that a user can search.

use gpui_kit::{Action, Context, Window};

use super::{
    Shell,
    elements::NO_VERIFICATION,
    palette::{self, Entry},
};
use crate::{
    actions::{
        About, ApplyManifest, LargerText, Reconnect, Refresh, ResetTextSize, SelectNamespaces,
        ShowAttention, ShowComparison, ShowContexts, ShowReleases, ShowSettings, SmallerText,
        ToggleDetails, ToggleDock, ToggleProtection,
    },
    assets::IconName,
    model::{Destination, DetailTab, kinds::plural},
};

/// The number of objects that the palette offers. The search in a list finds the
/// others.
const OBJECT_LIMIT: usize = 20_000;

impl Shell {
    pub(super) fn show_commands(&self, window: &mut Window, cx: &mut Context<Self>) {
        palette::open(
            "Search resources, commands, and contexts",
            self.entries(cx),
            window,
            cx,
        );
    }

    fn entries(&self, cx: &mut Context<Self>) -> Vec<Entry> {
        fn command(icon: IconName, label: &'static str, action: impl Action) -> Entry {
            Entry::action("Commands", icon, label, action)
        }
        let mut entries = Vec::new();
        if let Some(model) = self
            .model(cx)
            .filter(|model| model.read(cx).api().is_some())
        {
            entries.extend([
                command(IconName::TriangleAlert, "Needs attention", ShowAttention),
                command(IconName::Layers, "Select namespaces", SelectNamespaces),
                command(IconName::Columns2, "Compare", ShowComparison),
                command(IconName::Package, "Helm releases", ShowReleases),
                command(
                    IconName::PanelRight,
                    "Show or hide the details",
                    ToggleDetails,
                ),
                command(
                    IconName::PanelBottom,
                    "Show or hide the logs, shells, and ports",
                    ToggleDock,
                ),
                command(IconName::FileCode, "Apply YAML…", ApplyManifest),
                command(IconName::RefreshCw, "Refresh the page", Refresh),
                command(IconName::Plug, "Reconnect", Reconnect),
                command(IconName::Lock, "Allow or forbid changes", ToggleProtection),
            ]);
            let show = |destination: Destination| {
                let model = model.clone();
                move |_: &mut Window, cx: &mut gpui_kit::App| {
                    model.update(cx, |model, cx| model.show(destination.clone(), cx));
                }
            };
            let cluster = model.read(cx);
            entries.extend(cluster.resources().iter().map(|resource| {
                let resource = resource.resource.clone();
                let label = plural(&resource);
                let group = resource.group.clone();
                Entry::call(
                    "Types",
                    IconName::List,
                    label,
                    show(Destination::Kind(resource)),
                )
                .detail(group)
            }));
            entries.extend(
                cluster
                    .all_objects()
                    .take(OBJECT_LIMIT)
                    .map(|(resource, object)| {
                        let reference = wheelhouse_core::ObjectRef {
                            resource: resource.clone(),
                            key: object.key().clone(),
                        };
                        let detail = match object.namespace() {
                            Some(namespace) => format!("{} in {namespace}", resource.kind),
                            None => resource.kind.clone(),
                        };
                        let destination = Destination::Object(reference, DetailTab::Overview);
                        Entry::call(
                            "Resources",
                            IconName::Box,
                            object.name().to_owned(),
                            show(destination),
                        )
                        .detail(detail)
                    }),
            );
        }
        let shell = cx.weak_entity();
        entries.extend(self.known_contexts().map(|context| {
            let (shell, target) = (shell.clone(), context.clone());
            Entry::call(
                "Contexts",
                IconName::ShipWheel,
                context.name.clone(),
                move |window, cx| {
                    // The window can be closed.
                    let _ = shell.update(cx, |shell, cx| shell.open(&target, window, cx));
                },
            )
            .detail(if context.skips_verification {
                format!("{}, {NO_VERIFICATION}", context.server)
            } else {
                context.server.clone()
            })
        }));
        entries.extend([
            command(IconName::ShipWheel, "All contexts", ShowContexts),
            command(IconName::SlidersHorizontal, "Settings", ShowSettings),
            command(IconName::Command, "Larger text", LargerText),
            command(IconName::Command, "Smaller text", SmallerText),
            command(IconName::Command, "Original text size", ResetTextSize),
            command(IconName::Command, "About Wheelhouse", About),
        ]);
        entries
    }
}
