//! Keep local callbacks on the thread that owns them. With PipeWire 1.0
//! callbacks can run on the data thread whenever nobody has entered the
//! main loop, including between calls to iterate and during teardown.
//! Create this guard before the first object and drop it after the last.
use pipewire::{loop_::Timeout, main_loop::MainLoopRc};

pub(crate) struct Entered(pub(crate) MainLoopRc);

impl Entered {
    pub(crate) fn new() -> Result<Self, pipewire::Error> {
        let main = MainLoopRc::new(None)?;
        // SAFETY: Drop pairs this with leave, on this thread, also when
        // making the node fails.
        unsafe { main.loop_().enter() };
        Ok(Self(main))
    }

    pub(crate) fn iterate(&self, timeout: Timeout) -> i32 {
        // SAFETY: entered in new until Drop.
        unsafe { self.0.loop_().iterate_unguarded(timeout) }
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        // SAFETY: new entered this loop once, on this thread.
        unsafe { self.0.loop_().leave() };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pipewire as pw;
    use pw::{
        context::ContextRc,
        core::{CoreRc, PW_ID_CORE},
        types::ObjectType,
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    /// Waits until PipeWire did everything asked of `core` before.
    fn roundtrip(main: &Entered, core: &CoreRc) {
        let done = Rc::new(Cell::new(false));
        let pending = core.sync(0).unwrap();
        let _events = core
            .add_listener_local()
            .done({
                let done = done.clone();
                move |id, seq| done.set(done.get() || (id == PW_ID_CORE && seq == pending))
            })
            .register();
        for _ in 0..250 {
            if done.get() {
                return;
            }
            main.iterate(Timeout::Finite(Duration::from_millis(20)));
        }
        panic!("PipeWire didn't answer");
    }

    /// The nodes of this name, as another program sees them, once it removed
    /// `remove`.
    pub(crate) fn nodes(name: &str, remove: Option<u32>) -> Vec<u32> {
        let main = Entered::new().unwrap();
        let core = ContextRc::new(&main.0, None)
            .unwrap()
            .connect_rc(None)
            .unwrap();
        let registry = core.get_registry_rc().unwrap();
        let found = Rc::new(RefCell::new(Vec::new()));
        let _events = registry
            .add_listener_local()
            .global({
                let (found, name) = (found.clone(), name.to_owned());
                move |global| {
                    let named = global.props.and_then(|p| p.get(*pw::keys::NODE_NAME));
                    if matches!(global.type_, ObjectType::Node) && named == Some(name.as_str()) {
                        found.borrow_mut().push(global.id);
                    }
                }
            })
            .global_remove({
                let found = found.clone();
                move |id| found.borrow_mut().retain(|&node| node != id)
            })
            .register();
        roundtrip(&main, &core);
        if let Some(node) = remove {
            assert!(found.borrow().contains(&node), "wrong PipeWire test node");
            let _ = registry.destroy_global(node);
            roundtrip(&main, &core);
        }
        let found = found.borrow().clone();
        found
    }
}
