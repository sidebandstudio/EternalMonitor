//! ScreenCast owns virtual monitors too. A combined RemoteDesktop session
//! keeps pointer coordinates and permission tied to that same PipeWire node.
use super::{Error, Options};
use ashpd::desktop::{
    remote_desktop::{DeviceType, RemoteDesktop},
    screencast::{CursorMode, Screencast, SourceType, Stream},
    PersistMode, Session,
};
use futures_util::StreamExt;
use std::{
    os::fd::{AsRawFd, OwnedFd},
    sync::Arc,
    time::Duration,
};

pub(crate) struct Remote {
    pub api: RemoteDesktop<'static>,
    pub session: Session<'static, RemoteDesktop<'static>>,
    pub node: u32,
    pub size: Option<(i32, i32)>,
    pub touch: bool,
    pub runtime: tokio::runtime::Handle,
    mapping: Option<String>,
    pub eis: std::sync::OnceLock<crate::input::linux::Eis>,
}

enum Grant {
    Screen(Session<'static, Screencast<'static>>),
    Controls(Arc<Remote>),
}

pub(super) struct Portal {
    runtime: tokio::runtime::Runtime,
    grant: Option<Grant>,
    pub closed: tokio::task::JoinHandle<()>,
    remote: OwnedFd,
    node: u32,
}

fn one(streams: &[Stream], kind: SourceType) -> Result<&Stream, Error> {
    let [screen] = streams else {
        return Err("Choose exactly one display".into());
    };
    if screen.source_type().is_some_and(|t| t != kind) {
        return Err("The portal returned a different kind of display".into());
    }
    Ok(screen)
}

impl Portal {
    pub fn choose(options: &Options) -> Result<Self, Error> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let (grant, closed, remote, node) = runtime.block_on(async {
            let portal = Screencast::new().await?;
            let kind = if options.extend.is_some() {
                SourceType::Virtual
            } else {
                SourceType::Monitor
            };
            if !portal.available_source_types().await?.contains(kind) {
                return Err::<_, Error>(
                    "This desktop cannot share the requested display. Extension requires a portal with Virtual support.".into(),
                );
            }
            let cursor = if portal.available_cursor_modes().await?.contains(CursorMode::Embedded) {
                CursorMode::Embedded
            } else {
                CursorMode::Hidden
            };
            if options.input {
                let api = RemoteDesktop::new().await?;
                let session = api.create_session().await?;
                let mut closed = session.receive_closed().await?;
                let needed = DeviceType::Keyboard | DeviceType::Pointer;
                let types = api.available_device_types().await? & (needed | DeviceType::Touchscreen);
                if !types.contains(needed) {
                    return Err("The desktop portal cannot provide keyboard and pointer input.".into());
                }
                api.select_devices(&session, types, None, PersistMode::DoNot)
                    .await?.response()?;
                portal.select_sources(&session, cursor, kind.into(), false, None, PersistMode::DoNot)
                    .await?.response()?;
                let granted = api.start(&session, None).await?.response()?;
                if !granted.devices().contains(needed) {
                    return Err("Keyboard and pointer permission are required for input".into());
                }
                let screen = one(granted.streams().unwrap_or_default(), kind)?;
                let node = screen.pipe_wire_node_id();
                let size = screen.size().filter(|&(w,h)| w > 0 && h > 0);
                let mapping = if size.is_none() && options.extend.is_some() {
                    screen.mapping_id().map(str::to_owned)
                } else {
                    None
                };
                let fd = portal.open_pipe_wire_remote(&session).await?;
                let grant = Grant::Controls(Arc::new(Remote {
                    api, session, node,
                    size, mapping, eis: Default::default(),
                    touch: granted.devices().contains(DeviceType::Touchscreen),
                    runtime: tokio::runtime::Handle::current(),
                }));
                let closed = tokio::spawn(async move { closed.next().await; });
                return Ok((grant, closed, fd, node));
            }
            let session = portal.create_session().await?;
            let mut closed = session.receive_closed().await?;
            portal.select_sources(&session, cursor, kind.into(), false, None, PersistMode::DoNot)
                .await?.response()?;
            let selection = portal.start(&session, None).await?.response()?;
            let node = one(selection.streams(), kind)?.pipe_wire_node_id();
            let fd = portal.open_pipe_wire_remote(&session).await?;
            let closed = tokio::spawn(async move { closed.next().await; });
            Ok((Grant::Screen(session), closed, fd, node))
        })?;
        Ok(Self {
            runtime,
            grant: Some(grant),
            closed,
            remote,
            node,
        })
    }
    pub fn controls(&self) -> Option<std::sync::Weak<Remote>> {
        match self.grant.as_ref()? {
            Grant::Controls(r) => Some(Arc::downgrade(r)),
            _ => None,
        }
    }
    pub fn prepare_input(&self, pixels: (u32, u32)) -> Result<(), Error> {
        // The virtual monitor is only created once PipeWire has negotiated
        // a size. Earlier, there is no absolute input region to bind to.
        if let Some(Grant::Controls(remote)) = &self.grant {
            if let Some(mapping) = &remote.mapping {
                let input = self.runtime.block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(6),
                        crate::input::linux::Eis::connect(remote, mapping, pixels),
                    )
                    .await
                    .map_err(|_| "The desktop did not provide input for the virtual monitor")?
                })?;
                remote
                    .eis
                    .set(input)
                    .map_err(|_| "Input already connected")?;
            }
        }
        Ok(())
    }
    pub fn source(&self, options: &Options) -> String {
        let caps = options
            .extend
            .map(|s| format!(" ! {}", virtual_caps(s)))
            .unwrap_or_default();
        format!(
            "pipewiresrc fd={} path={} always-copy=true{caps}",
            self.remote.as_raw_fd(),
            self.node
        )
    }
}

fn virtual_caps(size: super::Size) -> String {
    // Mutter advertises a variable framerate (0/1) with a separate
    // maximum. Let PipeWire negotiate it and pace frames in the host.
    format!("video/x-raw,width={},height={}", size.width, size.height)
}

impl Drop for Portal {
    fn drop(&mut self) {
        // Even dropping a proxy schedules D-Bus work.
        if let Some(grant) = self.grant.take() {
            self.runtime.block_on(async move {
                let _ = tokio::time::timeout(Duration::from_secs(1), async {
                    match &grant {
                        Grant::Screen(s) => s.close().await,
                        Grant::Controls(r) => r.session.close().await,
                    }
                })
                .await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gstreamer_app::gst;

    #[test]
    fn virtual_display_accepts_variable_rate_but_keeps_the_requested_size() {
        gst::init().unwrap();
        let requested: gst::Caps = virtual_caps("960x540".parse().unwrap()).parse().unwrap();
        let offered = |width: i32, fps: i32| {
            gst::Caps::builder("video/x-raw")
                .field("format", "BGRx")
                .field("width", width)
                .field("height", 540i32)
                .field("framerate", gst::Fraction::new(fps, 1))
                .build()
        };
        assert!(requested.can_intersect(&offered(960, 0)));
        assert!(requested.can_intersect(&offered(960, 60)));
        assert!(!requested.can_intersect(&offered(1280, 0)));
    }
}
