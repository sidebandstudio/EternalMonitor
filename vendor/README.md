# Vendored crates

Cargo builds these in place of the crates.io release (`[patch.crates-io]` in
the workspace `Cargo.toml`). Each keeps its upstream license files.

## wayland-client 0.31.14

Copied from the [crates.io release](https://crates.io/crates/wayland-client/0.31.14)
of wayland-client (MIT). The only source change is marked `EternalMonitor patch`
in `src/event_queue.rs`.

When a Wayland desktop removes the last pointer, both winit and the clipboard
can release their pointer in response to a seat capability change. A pointer
frame already in the queue then arrives without the proxy data both clients
require. This crashed the Linux window when a Plasma sharing session ended.
Discard events for released pointers at dispatch. Other interfaces, including
ones with protocol destructor events, keep their existing behavior.

Run `cargo test -p eternal-host --test wayland_pointer` on Linux when upgrading.
Remove the patch once the unmodified dependency passes that regression test.

## egui-wgpu 0.36.2

Copied from the crates.io release of egui-wgpu 0.36.2
(https://github.com/emilk/egui, MIT OR Apache-2.0), without its `Cargo.lock`
and `Cargo.toml.orig`. Every change is marked `EternalMonitor patch`.

Why: the PC window must survive the loss of its graphics device, as in a
driver reset or a device removed while another program uses the GPU. The
release panics on the next frame ("Failed to create staging buffer for index
data"), because wgpu gives no staging buffer once the device is lost, and the
panic ends the app and the stream with it. 0.37.0 still does.

The patch:
- `Renderer::update_buffers` skips a frame whose staging buffer can't be made,
  and `Renderer::render` then draws nothing.
- The winit `Painter` watches each device's lost callback. A wgpu error
  outside an error scope counts as a loss too, where wgpu's default handler
  panics: a window whose device or surface fails is drawn on a new one.
- When the device is lost, or a frame's upload fails, the `Painter` drops the
  device, its surfaces and egui's renderer. eframe calls `set_window` before
  each paint, which makes new ones when `winit::Replacement` says: at once,
  then after 0.5 s, doubling up to 30 s. After 10 failures in a row (devices
  that could not be made, or new ones lost again before they drew for 10 s)
  it gives up, says so once, and the window stays blank. Streaming runs on
  its own devices and is not affected. The new device's first frame uploads
  the font atlas again. Other textures are the app's to load again
  (`host/src/gui/renderer.rs` counts devices for that).
- A replacement never blocks the window's thread. Two stages run on other
  threads, which the window polls each frame:
  - Listing adapters and making the device (`RenderState::new_device`). The
    loss handlers go on the device before anything is made on it.
  - egui's renderer (buffers, shaders, the pipeline), from the device, the
    format and the options only.
  - A driver can stall in either. Neither thread gets the window or a surface,
    so a stuck one neither keeps the window alive (eframe ends its loop only
    once the window is destroyed) nor touches it after it is gone. A late
    answer after quitting is dropped with the closed channel.
  - A stage that hasn't answered in 10 s, or that panicked, is a failed try,
    and no other starts while one is out; a late answer is still taken.
  - Between the stages, the window's thread makes the surface and checks the
    new adapter can draw on it (`RenderState::surface_format`). After them it
    configures the surface: DXGI sends the window messages while it makes the
    swapchain.
- With no surface to check against, a replacement could keep choosing an
  adapter that can't draw on the window, as on a hybrid PC.
  `replacement_candidates` gives the host's adapter choice only the adapter
  that last drew on the window, starting with the one from start, while it is
  listed. An adapter that can't draw on the window is left out of later tries
  until a replacement works. Adapters are told apart by `AdapterKey`: the
  LUID (from DXGI on DX12, and `VkPhysicalDeviceIDProperties` on Vulkan 1.1+
  on Windows, through the `ash` dependency at wgpu-hal's version), else the
  backend, PCI ids, type, name and PCI bus. wgpu's DX12 bus comes from the
  PCI ids alone, so identical cards differ only by LUID. A driver update or reset can
  give an adapter a new LUID, so an adapter is also found as the only listed
  one that differs in the LUID alone; two such are no match (no preference,
  nothing left out). The Vulkan LUID is read only when both the instance and
  the device are Vulkan 1.1+.
  The thread is named `winit::REPLACEMENT_THREAD`, so the host's panic hook
  treats a panic there as one failed try: it doesn't turn the virtual display
  off as it does for other background threads.
- `configure_surface` replaces the device, instead of panicking, when the
  adapter supports no surface any more.
- `RenderState` has no `available_adapters`. A DX12 adapter holds a device open
  on its card, so the list kept a device on every card, a laptop's sleeping
  one too, for as long as the window lived.
- A window hidden in the tray for 10 s (`winit::Rest`, allowed by the host when
  it hides the window) lets its device go and everything made on it, about all
  the graphics memory the app has while nobody is connected. Once the window is
  visible again a new one is made the way a lost one is replaced, off the
  window's thread. It counts neither as a loss nor as a failed try.
- `Renderer::upload_failed`, `winit::SKIPPED_FRAMES` and `winit::DEVICES_LOST`
  let the app see skipped frames and dropped devices. The host counts them, so
  a backend that only skips frames is never recorded as one that drew, and a
  device lost before the window worked is recorded as its backend's failure
  even if no replacement is ever made.
- A D3D12 device is only replaced once nothing holds the lost one, so the host
  drops the copy eframe keeps in `Frame` (`release_render_state`).

Drop this copy when an egui-wgpu release survives device loss, or carry the
patch to the version eframe moves to. When eframe moves on (0.37 uses
egui-wgpu 0.37) this patch stops applying, because `[patch.crates-io]` only
replaces 0.36.2: Cargo warns that the patch was not used. Then
`host/tests/window_device_loss.rs` is the guard. It fails to build without
the patch's `upload_failed` and `Replacement`, and on an unpatched release it
fails with the old panic.
