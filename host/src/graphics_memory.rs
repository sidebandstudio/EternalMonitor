//! What this process keeps on each graphics card, for measurements.
//!
//! Every test here is native and prints MEASURE lines. Run one at a time, each
//! in a process of its own: a driver keeps some of what its first use made.
//! `cargo test -p eternal-host --lib graphics_memory -- --ignored --nocapture <test>`

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
};

const MB: f64 = 1024.0 * 1024.0;

/// This process's memory on one card, as Task Manager counts it.
#[derive(Clone, Debug)]
pub(crate) struct InUse {
    pub(crate) card: String,
    pub(crate) dedicated: f64,
    pub(crate) shared: f64,
}

/// In MB, for each card Windows lists, the software one left out.
pub(crate) fn in_use() -> Vec<InUse> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
    let mut cards = Vec::new();
    for index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let desc = unsafe { adapter.GetDesc1() }.unwrap();
        if desc.Flags & 2 != 0 {
            continue;
        }
        let adapter: IDXGIAdapter3 = adapter.cast().unwrap();
        let used = |group| {
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            unsafe { adapter.QueryVideoMemoryInfo(0, group, &mut info) }.unwrap();
            info.CurrentUsage as f64 / MB
        };
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(0);
        cards.push(InUse {
            card: String::from_utf16_lossy(&desc.Description[..end]),
            dedicated: used(DXGI_MEMORY_SEGMENT_GROUP_LOCAL),
            shared: used(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL),
        });
    }
    cards
}

/// The maker of each card, in the order of Windows' list.
pub(crate) fn vendors() -> Vec<u32> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
    (0..)
        .map_while(|index| unsafe { factory.EnumAdapters1(index) }.ok())
        .map(|card| unsafe { card.GetDesc1() }.unwrap().VendorId)
        .collect()
}

pub(crate) fn print(state: &str) {
    // What was let go is given back a moment later.
    std::thread::sleep(Duration::from_millis(400));
    let cards: Vec<String> = in_use()
        .iter()
        .map(|c| format!("{} {:.0} + {:.0} MB", c.card, c.dedicated, c.shared))
        .collect();
    eprintln!("MEASURE {state}: {}", cards.join(", "));
}

/// A setting of a measurement, or what it is without one.
pub(crate) fn asked(name: &str, usual: &str) -> String {
    std::env::var(name).unwrap_or(usual.into())
}

pub(crate) fn asked_size() -> (u32, u32) {
    let size = asked("ETERNAL_MEASURE_SIZE", "2732x2048");
    let (width, height) = size.split_once('x').unwrap();
    (width.parse().unwrap(), height.parse().unwrap())
}

/// Middle, 95th of 100 and slowest, in ms.
pub(crate) fn times(mut all: Vec<Duration>) -> String {
    all.sort();
    let at = |q: f64| all[((all.len() - 1) as f64 * q) as usize].as_secs_f64() * 1e3;
    format!("{:.1} / {:.1} / {:.1} ms", at(0.5), at(0.95), at(1.0))
}

/// Runs `measured` while the card with the most memory copies pictures as
/// fast as it can, as with a game that takes all of it.
pub(crate) fn busy_card<T>(measured: impl FnOnce() -> T) -> T {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
            let adapter = (0..)
                .map_while(|index| factory.EnumAdapters1(index).ok())
                .max_by_key(|adapter| adapter.GetDesc1().unwrap().DedicatedVideoMemory)
                .unwrap();
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
            let (device, context) = (device.unwrap(), context.unwrap());
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 8192,
                Height: 8192,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let picture = || {
                let mut made = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut made))
                    .unwrap();
                made.unwrap()
            };
            let (one, other) = (picture(), picture());
            let mut done = None;
            let query = D3D11_QUERY_DESC {
                Query: D3D11_QUERY_EVENT,
                MiscFlags: 0,
            };
            device.CreateQuery(&query, Some(&mut done)).unwrap();
            let done = done.unwrap();
            let (mut began, mut rounds, mut copies) = (Instant::now(), 0u32, 1);
            while !stop.load(Ordering::Relaxed) {
                // Pictures of 8 to 16 ms, as a game's, without a pause.
                for _ in 0..copies {
                    context.CopyResource(&one, &other);
                    context.CopyResource(&other, &one);
                }
                context.End(&done);
                context.Flush();
                let mut finished = 0i32;
                while !stop.load(Ordering::Relaxed) && finished == 0 {
                    let to = Some(std::ptr::from_mut(&mut finished).cast());
                    let _ = context.GetData(&done, to, 4, 0);
                    std::thread::yield_now();
                }
                rounds += 1;
                // The card gets faster as it wakes.
                if rounds >= 4 && began.elapsed() < rounds * Duration::from_millis(8) {
                    (began, rounds, copies) = (Instant::now(), 0, copies * 2);
                }
            }
            eprintln!(
                "MEASURE the busy card's own pictures took {:.1} ms each",
                began.elapsed().as_secs_f64() * 1e3 / f64::from(rounds.max(1))
            );
        });
        // Until it runs.
        std::thread::sleep(Duration::from_millis(500));
        let result = measured();
        stop.store(true, Ordering::Relaxed);
        result
    })
}

mod tests {
    use super::*;

    /// Capture's device and its one staging copy, on each card.
    #[test]
    #[ignore = "native: measures real graphics cards"]
    fn what_captures_device_keeps() {
        let (width, height) = asked_size();
        print("nothing yet");
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        for index in 0.. {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
                break;
            };
            if unsafe { adapter.GetDesc1() }.unwrap().Flags & 2 != 0 {
                continue;
            }
            let mut device: Option<ID3D11Device> = None;
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
            }
            .unwrap();
            let device = device.unwrap();
            print(&format!("card {index}, a D3D11 device"));
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)) }.unwrap();
            print(&format!("card {index}, and a staging copy"));
            drop((staging, device));
            print(&format!("card {index}, let go"));
        }
    }

    /// The window's renderer without a window, with `ETERNAL_MEASURE_BACKEND`
    /// (dx12 or vulkan): the list of cards, the device, egui's renderer and a
    /// font atlas.
    #[test]
    #[ignore = "native: measures real graphics cards"]
    fn what_the_windows_renderer_keeps() {
        use eframe::egui;
        use eframe::egui_wgpu::{self, wgpu};
        let backends = match asked("ETERNAL_MEASURE_BACKEND", "vulkan").as_str() {
            "dx12" => wgpu::Backends::DX12,
            "both" => wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
            _ => wgpu::Backends::VULKAN,
        };
        let hints = match asked("ETERNAL_MEASURE_HINTS", "performance").as_str() {
            "memory" => wgpu::MemoryHints::MemoryUsage,
            _ => wgpu::MemoryHints::Performance,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        print("nothing yet");
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            // As in a shipped build: no debug layers.
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        print("an instance");
        let mut adapters = runtime.block_on(instance.enumerate_adapters(backends));
        print(&format!("the list of {} adapters", adapters.len()));
        let chosen = adapters
            .iter()
            .position(|a| a.get_info().device_type == wgpu::DeviceType::DiscreteGpu)
            .unwrap_or(0);
        let adapter = adapters.remove(chosen);
        drop(adapters);
        let info = adapter.get_info();
        print(&format!("only {} by {}", info.name, info.backend));
        let (device, queue) = runtime
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                memory_hints: hints,
                ..Default::default()
            }))
            .unwrap();
        print("a device");
        let mut renderer = egui_wgpu::Renderer::new(
            &device,
            wgpu::TextureFormat::Bgra8Unorm,
            egui_wgpu::RendererOptions::default(),
        );
        print("egui's renderer");
        let image = egui::epaint::ImageDelta::full(
            egui::ColorImage::filled([2048, 1024], egui::Color32::WHITE),
            egui::TextureOptions::LINEAR,
        );
        renderer.update_texture(&device, &queue, egui::TextureId::default(), &image);
        queue.submit([]);
        print("a font atlas of 2048x1024");
        let started = Instant::now();
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        eprintln!("MEASURE the upload took {:?}", started.elapsed());
        drop((renderer, queue, device, adapter, instance));
        print("let go");
    }
}
