//! ScreenCast owns virtual monitors too. A combined RemoteDesktop session
//! keeps pointer coordinates and permission tied to that same PipeWire node.
use super::{Error, Options};
use ashpd::desktop::{
    remote_desktop::{DeviceType, RemoteDesktop, SelectedDevices},
    screencast::{CursorMode, Screencast, SourceType, Stream, Streams},
    PersistMode, Response, Session, SessionPortal,
};
use ashpd::zbus::{self, zvariant};
use futures_util::StreamExt;
use std::{
    os::fd::OwnedFd,
    sync::{Arc, OnceLock},
    time::Duration,
};

pub(crate) struct Remote {
    pub api: RemoteDesktop<'static>,
    pub session: Arc<Session<'static, RemoteDesktop<'static>>>,
    pub node: u32,
    pub size: Option<(i32, i32)>,
    pub touch: bool,
    pub keyboard: bool,
    pub runtime: tokio::runtime::Handle,
    pub separate: bool,
    pub eis: std::sync::OnceLock<crate::input::linux::Eis>,
}

struct Source {
    node: u32,
    position: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
    mapping: Option<String>,
    remote: Option<OwnedFd>,
    metadata: bool,
}
impl Source {
    fn new(screen: &Stream, remote: OwnedFd, cursor: CursorMode) -> Self {
        Self {
            node: screen.pipe_wire_node_id(),
            position: screen.position(),
            size: screen.size().filter(|&(w, h)| w > 0 && h > 0),
            mapping: screen
                .mapping_id()
                .filter(|m| !m.is_empty())
                .map(str::to_owned),
            remote: Some(remote),
            metadata: cursor == CursorMode::Metadata,
        }
    }
}

pub(super) struct Portal {
    pub(super) runtime: &'static tokio::runtime::Runtime,
    grants: Grants,
    source: Source,
}

// ashpd shares its D-Bus connection for the lifetime of the process.
// Dropping the executor that services it after one session prevents the
// next viewer from even opening the chooser. Only the executor is shared.
pub(crate) fn runtime() -> Result<&'static tokio::runtime::Runtime, Error> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let bus = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("Desktop portal")
        .enable_all()
        .build()?;
    Ok(RUNTIME.get_or_init(|| bus))
}

#[derive(Default)]
struct Grants {
    picker: Option<zbus::Proxy<'static>>,
    screen: Option<Session<'static, Screencast<'static>>>,
    pending: Option<Session<'static, RemoteDesktop<'static>>>,
    controls: Option<Arc<Remote>>,
    closed: Vec<tokio::task::JoinHandle<()>>,
}

/// Keep the request handle while the picker is open. ashpd's start()
/// returns that handle only after the user has already answered.
async fn start<T: serde::de::DeserializeOwned + zvariant::Type>(
    api: &zbus::Proxy<'_>,
    session: &Session<'_, impl SessionPortal>,
    picker: &mut Option<zbus::Proxy<'static>>,
) -> Result<T, Error> {
    let bus = api.connection();
    let sender = bus
        .unique_name()
        .ok_or("The portal has no bus name")?
        .trim_start_matches(':')
        .replace('.', "_");
    let token = format!("em_{:016x}", getrandom::u64()?);
    let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let request = zbus::Proxy::new(
        bus,
        "org.freedesktop.portal.Desktop",
        path,
        "org.freedesktop.portal.Request",
    )
    .await?;
    // Subscribe before Start so even an immediate response is observed.
    let mut replies = request.receive_signal("Response").await?;
    let options =
        std::collections::HashMap::from([("handle_token", zvariant::Value::from(token.as_str()))]);
    *picker = Some(request.clone());
    let handle: zvariant::OwnedObjectPath = api.call("Start", &(session, "", options)).await?;
    if handle.as_str() != request.path().as_str() {
        return Err("The desktop returned a different picker handle".into());
    }
    let reply = replies.next().await.ok_or(ashpd::Error::NoResponse)?;
    picker.take();
    match reply.body().deserialize::<Response<T>>()? {
        Response::Ok(grant) => Ok(grant),
        Response::Err(error) => Err(error.into()),
    }
}

async fn wait_for<T>(
    request: impl std::future::Future<Output = Result<T, Error>>,
    current: impl Fn() -> bool,
) -> Result<T, Error> {
    tokio::pin!(request);
    while current() {
        tokio::select! {
            result = &mut request => {
                if current() {
                    return result;
                }
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    Err("Viewer left during display selection".into())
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

impl Grants {
    // Run this in the runtime, even after a cancelled request. Dropping
    // a proxy itself schedules D-Bus work.
    async fn close(&mut self) {
        for watch in self.closed.drain(..) {
            watch.abort();
        }
        let within = Duration::from_secs(1);
        if let Some(request) = self.picker.take() {
            // Withdraw the unanswered dialog before retiring its session.
            let _ = tokio::time::timeout(within, request.call::<_, _, ()>("Close", &())).await;
        }
        if let Some(r) = self.controls.take() {
            // Retire the stream's EIS devices while their logical monitor
            // still exists. The input channel only holds a weak reference.
            let session = Arc::clone(&r.session);
            drop(r);
            let _ = tokio::time::timeout(within, session.close()).await;
        }
        if let Some(s) = self.pending.take() {
            let _ = tokio::time::timeout(within, s.close()).await;
        }
        if let Some(s) = self.screen.take() {
            let _ = tokio::time::timeout(within, s.close()).await;
        }
    }

    async fn request(&mut self, options: &Options) -> Result<Source, Error> {
        let portal = Screencast::new().await?;
        let kind = if options.extend.is_some() {
            SourceType::Virtual
        } else {
            SourceType::Monitor
        };
        // Plasma 6.3 offers New Virtual Output only in ScreenCast's picker.
        // Combined RemoteDesktop would share the whole workspace.
        let available = portal.available_source_types().await?;
        let separate = kind == SourceType::Virtual
            && super::kde()
            && !available.contains(kind)
            && available.contains(SourceType::Monitor);
        if !available.contains(kind) && !separate {
            return Err::<_, Error>(
                    "This desktop cannot share the requested display. Extension requires a portal with Virtual support.".into(),
                );
        }
        let modes = portal.available_cursor_modes().await?;
        let cursor = if modes.contains(CursorMode::Metadata) {
            CursorMode::Metadata
        } else if modes.contains(CursorMode::Embedded) {
            CursorMode::Embedded
        } else {
            CursorMode::Hidden
        };
        let mut source = None;
        let interactive = options.input || options.pen;
        if separate || !interactive {
            let asked = if separate { SourceType::Monitor } else { kind };
            if separate {
                eprintln!("For Second Screen, choose New Virtual Output in the KDE picker.");
            }
            let session = self.screen.insert(portal.create_session().await?);
            let mut watch = session.receive_closed().await?;
            self.closed.push(tokio::spawn(async move {
                watch.next().await;
            }));
            portal
                .select_sources(
                    session,
                    cursor,
                    asked.into(),
                    false,
                    None,
                    PersistMode::DoNot,
                )
                .await?
                .response()?;
            let selection: Streams = start(&portal, session, &mut self.picker).await?;
            let chosen = if separate {
                let [selected] = selection.streams() else {
                    return Err(super::CHOOSE_KDE_VIRTUAL.into());
                };
                selected
            } else {
                one(selection.streams(), kind)?
            };
            source = Some(Source::new(
                chosen,
                portal.open_pipe_wire_remote(session).await?,
                cursor,
            ));
        }
        if interactive {
            let api = RemoteDesktop::new().await?;
            let session = self.pending.insert(api.create_session().await?);
            let mut watch = session.receive_closed().await?;
            self.closed.push(tokio::spawn(async move {
                watch.next().await;
            }));
            // A Pencil needs absolute pointer motion on its display
            // even on a desktop where the tablet cursor is separate.
            let needed = if options.input {
                DeviceType::Keyboard | DeviceType::Pointer
            } else {
                DeviceType::Pointer.into()
            };
            let requested = if options.input {
                needed | DeviceType::Touchscreen
            } else {
                needed
            };
            let types = api.available_device_types().await? & requested;
            if !types.contains(needed) {
                return Err("The desktop portal cannot provide the requested input.".into());
            }
            api.select_devices(session, types, None, PersistMode::DoNot)
                .await?
                .response()?;
            if !separate {
                portal
                    .select_sources(
                        session,
                        cursor,
                        kind.into(),
                        false,
                        None,
                        PersistMode::DoNot,
                    )
                    .await?
                    .response()?;
            }
            let granted: SelectedDevices = start(&api, session, &mut self.picker).await?;
            if !granted.devices().contains(needed) {
                return Err("The desktop did not grant the requested input permissions".into());
            }
            if !separate {
                let stream = one(granted.streams().unwrap_or_default(), kind)?;
                source = Some(Source::new(
                    stream,
                    portal.open_pipe_wire_remote(session).await?,
                    cursor,
                ));
            }
            let selected = source.as_ref().ok_or("No stream was selected")?;
            self.controls = Some(Arc::new(Remote {
                api,
                session: Arc::new(self.pending.take().ok_or("Missing input grant")?),
                node: selected.node,
                size: selected.size,
                separate,
                eis: Default::default(),
                keyboard: options.input,
                touch: options.input && granted.devices().contains(DeviceType::Touchscreen),
                runtime: tokio::runtime::Handle::current(),
            }));
        }
        source.ok_or_else(|| "No screen was shared".into())
    }
}

/// A buttons-only device has no screen session to borrow. The first
/// press asks for keyboard access. It is never queued across a prompt.
pub(crate) struct Shortcuts {
    pub session: u32,
    grant: tokio::sync::watch::Receiver<Option<std::sync::Weak<Remote>>>,
}

impl Shortcuts {
    pub fn ask(
        session: u32,
        current: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let (send, grant) = tokio::sync::watch::channel(None);
        runtime()?.spawn(async move {
            let mut grants = Grants::default();
            let live = || !send.is_closed() && current();
            if !live() {
                return;
            }
            match wait_for(grants.keyboard(), live).await {
                Ok(()) => {
                    if let Some(remote) = &grants.controls {
                        let _ = send.send(Some(Arc::downgrade(remote)));
                    }
                    while live() && !grants.closed.iter().any(|watch| watch.is_finished()) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let _ = send.send(None);
                }
                Err(error) => tracing::debug!(%error, "Keyboard access ended"),
            }
            grants.close().await;
        });
        Ok(Self { session, grant })
    }

    pub fn ended(&self) -> bool {
        self.grant.has_changed().is_err()
    }

    pub fn target(&self) -> Option<crate::input::linux::Target> {
        self.grant
            .borrow()
            .clone()
            .map(crate::input::linux::Target::Portal)
    }
}

impl Grants {
    async fn keyboard(&mut self) -> Result<(), Error> {
        let api = RemoteDesktop::new().await?;
        let session = self.pending.insert(api.create_session().await?);
        let mut watch = session.receive_closed().await?;
        self.closed.push(tokio::spawn(async move {
            watch.next().await;
        }));
        api.select_devices(
            session,
            DeviceType::Keyboard.into(),
            None,
            PersistMode::DoNot,
        )
        .await?
        .response()?;
        let granted: SelectedDevices = start(&api, session, &mut self.picker).await?;
        if !granted.devices().contains(DeviceType::Keyboard) {
            return Err("No keyboard permission".into());
        }
        let remote = self.controls.insert(Arc::new(Remote {
            api,
            session: Arc::new(self.pending.take().ok_or("Missing keyboard grant")?),
            node: 0,
            size: None,
            touch: false,
            keyboard: true,
            separate: false,
            eis: Default::default(),
            runtime: tokio::runtime::Handle::current(),
        }));
        // Some portals support only the older keyboard notification API.
        match tokio::time::timeout(
            Duration::from_secs(5),
            crate::input::linux::Eis::keyboard(remote),
        )
        .await?
        {
            Ok(eis) => {
                let _ = remote.eis.set(eis);
            }
            Err(error) => tracing::debug!(%error,"Using keyboard notifications"),
        }
        Ok(())
    }
}

impl Portal {
    pub fn choose(options: &Options, current: impl Fn() -> bool) -> Result<Self, Error> {
        let runtime = runtime()?;
        let mut grants = Grants::default();
        let result = runtime.block_on(wait_for(grants.request(options), current));
        if result.is_err() {
            runtime.block_on(grants.close());
        }
        Ok(Self {
            runtime,
            grants,
            source: result?,
        })
    }
    pub fn ended(&self) -> bool {
        self.grants.closed.iter().any(|watch| watch.is_finished())
    }
    pub fn position(&self) -> Option<(i32, i32)> {
        self.source.position
    }
    pub fn mapping(&self) -> Option<&str> {
        self.source.mapping.as_deref()
    }
    pub fn controls(&self) -> Option<std::sync::Weak<Remote>> {
        self.grants.controls.as_ref().map(Arc::downgrade)
    }
    pub fn prepare_input(
        &self,
        pixels: (u32, u32),
        region: Option<crate::input::CaptureGeometry>,
        current: impl Fn() -> bool,
    ) -> Result<(), Error> {
        // The virtual monitor is only created once PipeWire has negotiated
        // a size. Earlier, there is no absolute input region to bind to.
        if let Some(remote) = &self.grants.controls {
            if remote.separate || self.mapping().is_some() {
                // Prefer the compositor's stream-specific absolute input
                // region. A sized stream also supports the legacy portal API
                // when the desktop doesn't implement ConnectToEIS.
                let input = self.runtime.block_on(wait_for(
                    async {
                        tokio::time::timeout(
                            Duration::from_secs(6),
                            crate::input::linux::Eis::connect(
                                remote,
                                self.mapping(),
                                region,
                                pixels,
                            ),
                        )
                        .await
                        .map_err(|_| "The desktop did not provide input for the virtual monitor")?
                    },
                    current,
                ));
                match input {
                    Ok(input) => remote
                        .eis
                        .set(input)
                        .map_err(|_| "Input already connected")?,
                    Err(error) if remote.size.is_some() && !remote.separate => {
                        tracing::debug!(%error, "Using the portal's absolute input stream");
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }
    pub fn retarget(
        &self,
        area: crate::input::CaptureGeometry,
        region: Option<crate::input::CaptureGeometry>,
    ) {
        if let Some(eis) = self.grants.controls.as_ref().and_then(|r| r.eis.get()) {
            eis.retarget((area.width, area.height), region);
        }
    }

    pub fn reader(&mut self, options: &Options) -> Result<super::pipewire::Reader, Error> {
        super::pipewire::Reader::new(
            self.source
                .remote
                .take()
                .ok_or("PipeWire remote already in use")?,
            self.source.node,
            self.source.metadata,
            options.extend.filter(|_| !super::kde()),
            options.fps,
        )
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        self.runtime.block_on(self.grants.close());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_must_still_be_there_when_the_picker_answers() {
        let bus = runtime().unwrap();
        let live = std::cell::Cell::new(false);
        let before = async {
            live.set(true);
            Ok(())
        };
        assert!(bus.block_on(wait_for(before, || live.get())).is_err());
        assert!(!live.get(), "The picker was opened after disconnect");
        live.set(true);
        let during = async {
            live.set(false);
            Ok(())
        };
        assert!(bus.block_on(wait_for(during, || live.get())).is_err());
        assert!(!live.get(), "The viewer left as the picker answered");
    }

    #[test]
    fn the_bus_survives_a_cancelled_picker() {
        let bus = runtime().unwrap();
        let waiting = std::future::pending::<Result<(), Error>>();
        assert!(bus.block_on(wait_for(waiting, || false)).is_err());
        let next = runtime().unwrap();
        assert!(std::ptr::eq(bus, next));
        assert_eq!(
            next.block_on(wait_for(async { Ok(7) }, || true)).unwrap(),
            7
        );
    }
}
