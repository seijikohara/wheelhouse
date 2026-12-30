//! Commands, key bindings, and menus.

use gpui_kit::{
    Action, App, ClickEvent, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, Window, actions,
    component::input,
};

use crate::ui::held_keys;

/// The key context of the main window.
pub const WINDOW_CONTEXT: &str = "Wheelhouse";
/// The key context of a list with rows that the user can select.
pub const LIST_CONTEXT: &str = "WheelhouseList";

/// The website of the project.
pub const WEBSITE: &str = env!("CARGO_PKG_REPOSITORY");

actions!(
    wheelhouse,
    [
        /// Shows the version of the app.
        About,
        /// Shows the settings.
        ShowSettings,
        /// Closes the app.
        Quit,
        /// Hides the window.
        Hide,
        /// Hides the windows of all other apps.
        HideOthers,
        /// Shows the windows of all apps.
        ShowAll,
        /// Opens the website of the project.
        OpenWebsite,
        /// Closes the window.
        CloseWindow,
        /// Moves the window to the Dock.
        Minimize,
        /// Resizes the window to fit the screen.
        Zoom,
        /// Moves the keyboard focus to the search field of the page.
        Find,
        /// Shows the problems of the cluster.
        ShowAttention,
        /// Shows the pods.
        ShowPods,
        /// Shows the deployments.
        ShowDeployments,
        /// Shows the services.
        ShowServices,
        /// Shows the nodes.
        ShowNodes,
        /// Shows the Helm releases.
        ShowReleases,
        /// Compares two places.
        ShowComparison,
        /// Shows the list of contexts.
        ShowContexts,
        /// Shows the next cluster.
        NextCluster,
        /// Shows the previous cluster.
        PreviousCluster,
        /// Selects the namespaces.
        SelectNamespaces,
        /// Shows or hides the details.
        ToggleDetails,
        /// Shows or hides the logs, shells, and ports at the bottom.
        ToggleDock,
        /// Makes the text larger.
        LargerText,
        /// Makes the text smaller.
        SmallerText,
        /// Selects the original size of the text.
        ResetTextSize,
        /// Reads the content of the page again.
        Refresh,
        /// Shows all commands.
        ShowCommands,
        /// Connects to the cluster again.
        Reconnect,
        /// Allows changes for some time, or forbids them.
        ToggleProtection,
        /// Shows the commands for the selected objects.
        ShowObjectCommands,
        /// Applies the YAML of objects.
        ApplyManifest,
        /// Deletes the selected objects.
        Delete,
        /// Moves the selection to the next row.
        SelectNext,
        /// Moves the selection to the previous row.
        SelectPrevious,
        /// Performs the main command of the selected row.
        Confirm,
        /// Extends the selection to the next row.
        ExtendNext,
        /// Extends the selection to the previous row.
        ExtendPrevious,
        /// Moves the selection by one page down.
        PageDown,
        /// Moves the selection by one page up.
        PageUp,
        /// Selects the first row.
        SelectFirst,
        /// Selects the last row.
        SelectLast,
        /// Selects all rows.
        SelectAllRows,
        /// Ends a search, or closes the details.
        Dismiss,
        /// Selects the next match of the search.
        NextMatch,
        /// Selects the previous match of the search.
        PreviousMatch,
        /// Copies the selected names.
        CopyNames,
    ]
);

/// Registers the commands that work without a window, the keys, and the menus.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &OpenWebsite, cx| cx.open_url(WEBSITE));

    let window = Some(WINDOW_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-,", ShowSettings, window),
        KeyBinding::new("cmd-w", CloseWindow, window),
        KeyBinding::new("cmd-m", Minimize, window),
        KeyBinding::new("cmd-f", Find, window),
        KeyBinding::new("cmd-1", ShowAttention, window),
        KeyBinding::new("cmd-2", ShowPods, window),
        KeyBinding::new("cmd-3", ShowDeployments, window),
        KeyBinding::new("cmd-4", ShowServices, window),
        KeyBinding::new("cmd-5", ShowNodes, window),
        KeyBinding::new("cmd-6", ShowReleases, window),
        KeyBinding::new("cmd-t", ShowContexts, window),
        KeyBinding::new("ctrl-tab", NextCluster, window),
        KeyBinding::new("ctrl-shift-tab", PreviousCluster, window),
        KeyBinding::new("shift-cmd-n", SelectNamespaces, window),
        KeyBinding::new("alt-cmd-0", ToggleDetails, window),
        KeyBinding::new("ctrl-`", ToggleDock, window),
        KeyBinding::new("cmd-g", NextMatch, window),
        KeyBinding::new("shift-cmd-g", PreviousMatch, window),
        KeyBinding::new("escape", Dismiss, window),
        KeyBinding::new("cmd-=", LargerText, window),
        // The key that types a plus sign needs Shift on most keyboards.
        KeyBinding::new("cmd-+", LargerText, window),
        KeyBinding::new("cmd--", SmallerText, window),
        KeyBinding::new("cmd-0", ResetTextSize, window),
        KeyBinding::new("cmd-r", Refresh, window),
        KeyBinding::new("cmd-k", ShowCommands, window),
    ]);

    let list = Some(LIST_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("enter", Confirm, list),
        KeyBinding::new("shift-down", ExtendNext, list),
        KeyBinding::new("shift-up", ExtendPrevious, list),
        KeyBinding::new("pagedown", PageDown, list),
        KeyBinding::new("pageup", PageUp, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("cmd-a", SelectAllRows, list),
        KeyBinding::new("cmd-c", CopyNames, list),
        KeyBinding::new("cmd-down", ShowObjectCommands, list),
        KeyBinding::new("cmd-backspace", Delete, list),
    ]);
    // The key does the same in the Terminal app.
    let terminal = Some(wheelhouse_terminal::KEY_CONTEXT);
    cx.bind_keys([KeyBinding::new(
        "cmd-k",
        wheelhouse_terminal::Clear,
        terminal,
    )]);
    held_keys::init(cx);
    cx.set_menus(menus());
}

/// Returns a click handler that runs `action`. Buttons, menus, and keys
/// therefore share one implementation.
pub fn dispatch(
    action: impl Action + Clone,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
}

fn menus() -> Vec<Menu> {
    let menu = |name: &'static str, items: Vec<MenuItem>| Menu::new(name).items(items);
    vec![
        menu(
            "Wheelhouse",
            vec![
                MenuItem::action("About Wheelhouse", About),
                MenuItem::separator(),
                MenuItem::action("Settings…", ShowSettings),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Wheelhouse", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Wheelhouse", Quit),
            ],
        ),
        menu(
            "File",
            vec![
                MenuItem::action("Open Context…", ShowContexts),
                MenuItem::action("Reconnect", Reconnect),
                MenuItem::separator(),
                MenuItem::action("Protection…", ToggleProtection),
                MenuItem::separator(),
                MenuItem::action("Apply YAML…", ApplyManifest),
                MenuItem::separator(),
                MenuItem::action("Close Window", CloseWindow),
            ],
        ),
        menu(
            "Edit",
            vec![
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
                MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
                MenuItem::separator(),
                MenuItem::action("Find", Find),
            ],
        ),
        menu(
            "View",
            vec![
                MenuItem::action("Needs Attention", ShowAttention),
                MenuItem::action("Pods", ShowPods),
                MenuItem::action("Deployments", ShowDeployments),
                MenuItem::action("Services", ShowServices),
                MenuItem::action("Nodes", ShowNodes),
                MenuItem::action("Helm Releases", ShowReleases),
                MenuItem::action("Compare…", ShowComparison),
                MenuItem::separator(),
                MenuItem::action("Namespaces…", SelectNamespaces),
                MenuItem::action("Details", ToggleDetails),
                MenuItem::action("Logs, Shells, and Ports", ToggleDock),
                MenuItem::separator(),
                MenuItem::action("Larger Text", LargerText),
                MenuItem::action("Smaller Text", SmallerText),
                MenuItem::action("Original Text Size", ResetTextSize),
                MenuItem::separator(),
                MenuItem::action("Refresh", Refresh),
                MenuItem::action("All Commands…", ShowCommands),
            ],
        ),
        menu(
            "Window",
            vec![
                MenuItem::action("Next Cluster", NextCluster),
                MenuItem::action("Previous Cluster", PreviousCluster),
                MenuItem::separator(),
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
            ],
        ),
        menu(
            "Help",
            vec![MenuItem::action("Wheelhouse on GitHub", OpenWebsite)],
        ),
    ]
}
