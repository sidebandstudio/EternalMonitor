//! An input-only session needs a desktop rectangle but never a duplication
//! handle. Keep display enumeration off the input path, including on hotplug.
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::capture;
#[cfg(any(windows, test))]
use crate::capture::OutputInfo;
use crate::control::{CaptureTarget, SharedControl};
use crate::input::{CaptureGeometry, Injector};

const REFRESH: Duration = Duration::from_secs(1);

pub(super) struct Reading {
    at: Instant,
    target: CaptureTarget,
    geometry: Option<CaptureGeometry>,
}

pub(super) fn observe(shared: &SharedControl) -> std::io::Result<mpsc::Receiver<Reading>> {
    let (tx, rx) = mpsc::channel(1);
    if shared.tablet_mode {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("tablet-display".into())
            .spawn(move || {
                while !tx.is_closed() {
                    let at = Instant::now();
                    let target = shared.capture_target.lock().clone();
                    let geometry = current(&shared, &target);
                    if tx
                        .blocking_send(Reading {
                            at,
                            target,
                            geometry,
                        })
                        .is_err()
                    {
                        break;
                    }
                    std::thread::sleep(REFRESH);
                }
            })?;
    }
    Ok(rx)
}

fn current(shared: &SharedControl, target: &CaptureTarget) -> Option<CaptureGeometry> {
    #[cfg(windows)]
    if !capture::synthetic_requested() {
        let outputs = capture::listing::outputs(shared);
        return map(&outputs, target, shared.vdd_output.lock().as_deref());
    }
    // The simulator's normal synthetic desktop, without producing frames.
    let _ = shared;
    let (width, height) = capture::synthetic::synthetic_size();
    (*target == CaptureTarget::PrimaryAuto).then_some(CaptureGeometry {
        left: 0,
        top: 0,
        width,
        height,
    })
}

/// A missing monitor must never redirect a stroke onto another screen.
#[cfg(any(windows, test))]
fn map(
    outputs: &[OutputInfo],
    target: &CaptureTarget,
    managed: Option<&str>,
) -> Option<CaptureGeometry> {
    let output = outputs.iter().find(|o| {
        o.width > 0
            && o.height > 0
            && Some(o.device_name.as_str()) != managed
            && match target {
                CaptureTarget::PrimaryAuto => o.is_primary,
                CaptureTarget::Output(name) => o.device_name == *name,
                CaptureTarget::VirtualExtended => false,
            }
    })?;
    Some(CaptureGeometry {
        left: output.left,
        top: output.top,
        width: output.width,
        height: output.height,
    })
}

/// Called on the transport thread, in order with pen events. A slow or
/// wedged display driver must not leave a stale target or a held contact.
pub(super) fn apply(
    last: Option<&Reading>,
    shared: &SharedControl,
    input: &Injector,
) -> Option<CaptureGeometry> {
    let geometry = last
        .filter(|reading| {
            reading.at.elapsed() < REFRESH * 3 && reading.target == *shared.capture_target.lock()
        })
        .and_then(|r| r.geometry);
    let mut mapped = shared.capture_geometry.lock();
    if *mapped != geometry {
        *mapped = geometry;
        drop(mapped);
        input.reset();
        tracing::info!(?geometry, "Graphics tablet mapping changed");
    }
    geometry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::norm_to_output_pixel;

    fn output(name: &str, left: i32) -> OutputInfo {
        OutputInfo {
            adapter_index: 0,
            output_index: 0,
            device_name: name.into(),
            width: 1920,
            height: 1080,
            left,
            top: 0,
            is_primary: left == 0,
            adapter_name: String::new(),
            adapter_id: (0, 1),
        }
    }

    #[test]
    fn input_drops_the_previous_target_immediately_and_expires_stalled_readings() {
        let shared = SharedControl::new(9876, 15_000_000);
        let input = crate::input::InputThread::default().begin(Default::default());
        let mut reading = Reading {
            at: Instant::now(),
            target: CaptureTarget::PrimaryAuto,
            geometry: map(&[output("main", 0)], &CaptureTarget::PrimaryAuto, None),
        };
        assert!(apply(Some(&reading), &shared, &input).is_some());
        *shared.capture_target.lock() = CaptureTarget::Output("left".into());
        assert!(apply(Some(&reading), &shared, &input).is_none());
        assert_eq!(*shared.capture_geometry.lock(), None);
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        reading.at -= REFRESH * 3;
        assert!(apply(Some(&reading), &shared, &input).is_none());
    }

    #[test]
    fn named_display_maps_both_corners_and_never_falls_back() {
        let outputs = [output("left", -1920), output("main", 0)];
        let selected = CaptureTarget::Output("left".into());
        let rect = map(&outputs, &selected, None).unwrap();
        assert_eq!(norm_to_output_pixel(0, 0, rect), (-1920, 0));
        assert_eq!(norm_to_output_pixel(u16::MAX, u16::MAX, rect), (-1, 1079));
        assert_eq!(
            map(&outputs, &CaptureTarget::PrimaryAuto, None)
                .unwrap()
                .left,
            0
        );
        assert_eq!(map(&outputs[1..], &selected, None), None);
        assert_eq!(map(&outputs, &selected, Some("left")), None);
        assert_eq!(map(&outputs, &CaptureTarget::VirtualExtended, None), None);
    }
}
