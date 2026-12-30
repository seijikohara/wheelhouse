//! The forwarded ports of an open context.

use std::net::SocketAddr;

use futures_util::StreamExt as _;
use gpui_kit::{App, AppContext as _, Context, Entity, Task};
use wheelhouse_core::{Control, Error, ForwardStatus, ObjectRef};

use super::ClusterModel;
use crate::settings::{SavedForward, Settings};

/// The state of a forwarded port.
pub enum ForwardState {
    /// The user can start it again.
    Off,
    Starting,
    On(SocketAddr, Option<ForwardStatus>),
    Failed(Error),
}

/// A port of an object that the Mac offers under a port of its own.
pub struct Forward {
    id: usize,
    pub object: ObjectRef,
    pub port: u16,
    /// The port of the Mac. `None` means that the system selects a free one.
    pub local_port: Option<u16>,
    pub state: ForwardState,
    /// The work ends when the app drops it.
    work: Option<Task<()>>,
}

impl Forward {
    pub fn id(&self) -> usize {
        self.id
    }

    pub fn is_on(&self) -> bool {
        matches!(self.state, ForwardState::Starting | ForwardState::On(..))
    }
}

pub struct Forwards {
    model: Entity<ClusterModel>,
    items: Vec<Forward>,
    next_id: usize,
}

impl Forwards {
    /// Returns the ports of the previous start. They stay closed until the user starts
    /// them.
    pub fn new(model: Entity<ClusterModel>, cx: &mut Context<Self>) -> Self {
        let context = model.read(cx).id().to_owned();
        let saved = Settings::get(cx).forwards.iter();
        let items: Vec<Forward> = saved
            .filter(|forward| forward.context == context)
            .enumerate()
            .map(|(id, forward)| Forward {
                id,
                object: forward.object.clone(),
                port: forward.port,
                local_port: Some(forward.local_port),
                state: ForwardState::Off,
                work: None,
            })
            .collect();
        Self {
            model,
            next_id: items.len(),
            items,
        }
    }

    /// Returns the name of the context for a command.
    pub fn context_name(&self, cx: &App) -> String {
        self.model.read(cx).context().name.clone()
    }

    pub fn items(&self) -> &[Forward] {
        &self.items
    }

    /// Opens a port of the Mac for a port of an object.
    pub fn add(
        &mut self,
        object: ObjectRef,
        port: u16,
        local_port: Option<u16>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Forward {
            id,
            object,
            port,
            local_port,
            state: ForwardState::Off,
            work: None,
        });
        self.start(id, cx);
    }

    pub fn start(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(api) = self.model.read(cx).api() else {
            let error = self.model.read(cx).no_connection();
            self.change(id, ForwardState::Failed(error), cx);
            return;
        };
        let Some(forward) = self.item(id) else {
            return;
        };
        forward.state = ForwardState::Starting;
        let object = forward.object.clone();
        let (port, local_port) = (forward.port, forward.local_port);
        let opening = cx.background_spawn(async move {
            api.forward(&object, port, local_port, &Control::default())
        });
        let work = cx.spawn(async move |this, cx| {
            let (address, mut statuses) = match opening.await {
                Ok(opened) => opened,
                Err(error) => {
                    // The tab can be closed.
                    let _ = this.update(cx, |this, cx| {
                        this.change(id, ForwardState::Failed(error), cx);
                    });
                    return;
                }
            };
            let is_open = this.update(cx, |this, cx| {
                if let Some(forward) = this.item(id) {
                    // The next start selects the same port.
                    forward.local_port = Some(address.port());
                }
                this.change(id, ForwardState::On(address, None), cx);
                this.save(cx);
            });
            if is_open.is_err() {
                return;
            }
            while let Some(status) = statuses.next().await {
                let is_open = this.update(cx, |this, cx| {
                    this.change(id, ForwardState::On(address, Some(status)), cx);
                });
                if is_open.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| this.change(id, ForwardState::Off, cx));
        });
        if let Some(forward) = self.item(id) {
            forward.work = Some(work);
        }
        cx.notify();
    }

    /// Closes the port. The entry stays, so the user can start it again.
    pub fn stop(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(forward) = self.item(id) {
            forward.work = None;
            forward.state = ForwardState::Off;
        }
        cx.notify();
    }

    pub fn remove(&mut self, id: usize, cx: &mut Context<Self>) {
        self.items.retain(|forward| forward.id != id);
        self.save(cx);
        cx.notify();
    }

    fn item(&mut self, id: usize) -> Option<&mut Forward> {
        self.items.iter_mut().find(|forward| forward.id == id)
    }

    fn change(&mut self, id: usize, state: ForwardState, cx: &mut Context<Self>) {
        if let Some(forward) = self.item(id) {
            forward.state = state;
        }
        cx.notify();
    }

    fn save(&self, cx: &mut Context<Self>) {
        let context = self.model.read(cx).id().to_owned();
        let forwards: Vec<SavedForward> = self
            .items
            .iter()
            .filter_map(|forward| {
                Some(SavedForward {
                    context: context.clone(),
                    object: forward.object.clone(),
                    port: forward.port,
                    local_port: forward.local_port?,
                })
            })
            .collect();
        Settings::update(cx, |values| {
            values.forwards.retain(|forward| forward.context != context);
            values.forwards.extend(forwards);
        });
    }
}
