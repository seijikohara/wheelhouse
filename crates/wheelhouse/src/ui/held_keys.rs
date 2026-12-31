//! Keys that the user still holds when a dialog shows something new.
//!
//! The Return key can open or confirm a dialog and still be down when the dialog shows
//! another content. macOS then repeats the key. A repeat must not confirm a change that
//! the user has not read.
//!
//! A key binding does not know whether a key repeats. The fields in a dialog therefore
//! have no binding for the Return key, and the event reaches listeners.

use gpui_kit::{
    App, Div, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, NoAction,
    ParentElement as _, Window, base::actions::Confirm, component::button::Button, div,
};

/// The key context of the content of a dialog.
const DIALOG_CONTEXT: &str = "WheelhouseDialog";
/// The key context of a field in which the Return key starts a new line.
const LONG_TEXT_CONTEXT: &str = "WheelhouseLongText";
/// The key context that the library gives to a button that opens a list or a menu.
const POPOVER_BUTTON_CONTEXT: &str = "Popover";

/// Removes the Return key from the fields in a dialog, and the keys that open a list. The
/// library must have registered its keys before, because the last binding wins.
pub fn init(cx: &mut App) {
    let fields = format!("({DIALOG_CONTEXT} > Input) && !{LONG_TEXT_CONTEXT}");
    cx.bind_keys([
        KeyBinding::new("enter", NoAction, Some(&fields)),
        KeyBinding::new("enter", NoAction, Some(POPOVER_BUTTON_CONTEXT)),
        KeyBinding::new("space", NoAction, Some(POPOVER_BUTTON_CONTEXT)),
    ]);
}

/// Opens or closes the list of the button with the focus. The binding of the library would
/// do so again for each repeat of the key.
pub fn press_popover_button(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    let contexts = window.context_stack();
    let is_button =
        (contexts.last()).is_some_and(|context| context.contains(POPOVER_BUTTON_CONTEXT));
    if is_button && !event.is_held && (is_return(event) || is_space(event)) {
        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
    }
}

/// Keeps the repeats of the Return key from a dialog or an open list. `content` must contain all elements
/// of the dialog that can have the focus, except the buttons.
pub fn ignore_in_dialog<E: InteractiveElement>(content: E) -> E {
    content
        .key_context(DIALOG_CONTEXT)
        .capture_key_down(|event, _, cx| {
            if event.is_held && is_return(event) {
                cx.stop_propagation();
            }
        })
}

/// Keeps the repeats of the Return key and the Space key from a button. The key that
/// opened the dialog can still be down, and its release must not click the button.
pub fn ignore_in_button(button: Button) -> Button {
    button.capture_key_down(|event, window, _| {
        if event.is_held && (is_return(event) || is_space(event)) {
            window.prevent_default();
        }
    })
}

/// Shows a field with several lines in a dialog.
pub fn long_text(field: impl IntoElement) -> Div {
    div().key_context(LONG_TEXT_CONTEXT).child(field)
}

/// Returns whether the event is the Return key without other keys.
pub fn is_return(event: &KeyDownEvent) -> bool {
    event.keystroke.key == "enter" && !event.keystroke.modifiers.modified()
}

/// Returns whether the event is the Space key without other keys.
fn is_space(event: &KeyDownEvent) -> bool {
    event.keystroke.key == "space" && !event.keystroke.modifiers.modified()
}
