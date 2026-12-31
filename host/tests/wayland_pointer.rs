//! A compositor may withdraw a seat's last pointer in the same batch as
//! its last frame. Both winit and the clipboard expect live pointer data.
#![cfg(target_os = "linux")]

use std::{io::Write, os::unix::net::UnixStream};
use wayland_client::{
    protocol::{wl_pointer, wl_registry::WlRegistry, wl_seat},
    Connection, Dispatch, Proxy, QueueHandle,
};

struct Seat {
    pointer: Option<wl_pointer::WlPointer>,
    frames: usize,
}

wayland_client::delegate_noop!(Seat: WlRegistry);

impl Dispatch<wl_seat::WlSeat, ()> for Seat {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { .. } = event {
            state.pointer.take().unwrap().release();
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Seat {
    fn event(
        state: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        assert!(matches!(event, wl_pointer::Event::Frame));
        assert!(
            pointer.data::<()>().is_some(),
            "frame on a released pointer"
        );
        state.frames += 1;
    }
}

#[test]
fn removing_the_last_pointer_discards_its_queued_events() {
    let (client, mut server) = UnixStream::pair().unwrap();
    let connection = Connection::from_socket(client).unwrap();
    let mut queue = connection.new_event_queue::<Seat>();
    let handle = queue.handle();
    let registry = connection.display().get_registry(&handle, ());
    let seat = registry.bind::<wl_seat::WlSeat, _, _>(1, 5, &handle, ());
    let pointer = seat.get_pointer(&handle, ());
    let id = pointer.id().protocol_id();
    let mut state = Seat {
        pointer: Some(pointer),
        frames: 0,
    };

    // Local Wayland messages, in a single read. Each header contains the
    // target object, then the byte length and opcode in native byte order.
    let batch = [
        id,
        (8 << 16) | 5, // wl_pointer.frame
        seat.id().protocol_id(),
        12 << 16,
        0, // wl_seat.capabilities (none)
        id,
        (8 << 16) | 5, // already queued when the client releases it
    ];
    server
        .write_all(
            &batch
                .into_iter()
                .flat_map(u32::to_ne_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    connection.prepare_read().unwrap().read().unwrap();
    queue.dispatch_pending(&mut state).unwrap();
    assert!(state.pointer.is_none());
    assert_eq!(state.frames, 1);
}
