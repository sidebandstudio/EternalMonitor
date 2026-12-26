//! A PC on a free port for tests that start the transport or the supervisor.

use eternal_host::control::SharedControl;

/// The port stays bound, and the transport takes the bound socket over as
/// after a restart: nobody else can take the port in between.
pub fn on_a_free_port(bitrate_bps: u32) -> (u16, SharedControl) {
    let socket = eternal_host::transport::bind_stream_socket(([0, 0, 0, 0], 0).into()).unwrap();
    let port = socket.local_addr().unwrap().port();
    let shared = SharedControl::new(port, bitrate_bps);
    *shared.stream_socket.lock() = Some(socket);
    (port, shared)
}
