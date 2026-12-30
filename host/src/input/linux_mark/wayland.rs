//! A small layer surface anchored to the output under the pen. KWin and
//! wlroots expose this protocol. Neither keyboard nor pointer input is taken.
use super::*;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        wlr_layer::{
            Anchor, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{
        wl_output::{Transform, WlOutput},
        wl_shm,
        wl_surface::WlSurface,
    },
    Connection, EventQueue, QueueHandle,
};

pub(super) struct Overlay {
    queue: EventQueue<State>,
    state: State,
    compositor: CompositorState,
    shell: LayerShell,
    pool: SlotPool,
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    shm: Shm,
    current: Option<(WlOutput, LayerSurface)>,
    ready: bool,
}

impl Overlay {
    pub(super) fn new() -> Result<Self> {
        let conn = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init(&conn)?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh)?;
        let shell = LayerShell::bind(&globals, &qh)?;
        let shm = Shm::bind(&globals, &qh)?;
        let pool = SlotPool::new((side(DPI).pow(2) * 8) as usize, &shm)?;
        let mut state = State {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            shm,
            current: None,
            ready: false,
        };
        queue.roundtrip(&mut state)?;
        Ok(Self {
            queue,
            state,
            compositor,
            shell,
            pool,
        })
    }

    fn output(&self, place: Place) -> Option<(WlOutput, i32, i32)> {
        let outputs = &self.state.outputs;
        outputs.outputs().find_map(|output| {
            let info = outputs.info(&output)?;
            let (ox, oy) = info.logical_position.unwrap_or(info.location);
            let (w, h) = info.logical_size?;
            let (x, y) = (place.x - ox, place.y - oy);
            ((0..w).contains(&x) && (0..h).contains(&y)).then_some((output, x, y))
        })
    }
}

impl Surface for Overlay {
    fn show(&mut self, step: Step, place: Place, look: Look) -> Result<()> {
        if step == Step::Hide {
            self.state.current = None;
            self.queue.flush()?;
            return Ok(());
        }
        // Pump frame releases and output hotplug events on this thread,
        // never on the input path. Don't queue an unlimited trail of moves.
        self.queue.roundtrip(&mut self.state)?;
        let Some((output, x, y)) = self.output(place) else {
            self.state.current = None;
            self.queue.flush()?;
            return Ok(());
        };
        let new = self
            .state
            .current
            .as_ref()
            .is_none_or(|(old, _)| *old != output);
        let size = side(DPI);
        if new {
            let qh = self.queue.handle();
            let surface = self.compositor.create_surface(&qh);
            let region = Region::new(&self.compositor)?;
            surface.set_input_region(Some(region.wl_region()));
            let layer = self.shell.create_layer_surface(
                &qh,
                surface,
                Layer::Overlay,
                Some("EternalMonitor Pencil"),
                Some(&output),
            );
            layer.set_size(size as u32, size as u32);
            layer.set_anchor(Anchor::TOP | Anchor::LEFT);
            layer.set_exclusive_zone(-1);
            layer.set_margin(y - size / 2, 0, 0, x - size / 2);
            layer.commit();
            self.state.ready = false;
            self.state.current = Some((output, layer));
            while self.state.current.is_some() && !self.state.ready {
                self.queue.blocking_dispatch(&mut self.state)?;
            }
        }
        let Some((_, layer)) = &self.state.current else {
            return Ok(());
        };
        layer.set_margin(y - size / 2, 0, 0, x - size / 2);
        if new || matches!(step, Step::Paint { .. }) {
            let (buffer, data) =
                self.pool
                    .create_buffer(size, size, size * 4, wl_shm::Format::Argb8888)?;
            for (to, from) in data
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(pixels(look == Look::Faint))
            {
                to.copy_from_slice(&u32::from_le_bytes(*from).to_ne_bytes());
            }
            let surface = layer.wl_surface();
            buffer.attach_to(surface)?;
            surface.damage(0, 0, size, size);
        }
        layer.commit();
        self.queue.flush()?;
        Ok(())
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}
impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        if self.current.as_ref().is_some_and(|(old, _)| *old == output) {
            self.current = None;
        }
    }
}
impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.current.as_ref().is_some_and(|(_, old)| old == layer) {
            self.current = None;
        }
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.current.as_ref().is_some_and(|(_, old)| old == layer) {
            self.ready = true;
        }
    }
}
impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}
delegate_compositor!(State);
delegate_output!(State);
delegate_shm!(State);
delegate_layer!(State);
delegate_registry!(State);
