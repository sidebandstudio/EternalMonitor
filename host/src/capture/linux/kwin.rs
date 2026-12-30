//! KWin has no global pointer query on Wayland. For the lifetime of an
//! explicitly enabled second screen, ask it to report arrivals at edges.
//! Pointer motion still goes through the user's RemoteDesktop grant.
use super::{
    layout::Display,
    portal::{Portal, Remote},
    Error,
};
use ashpd::zbus::{message::Type, Connection, MatchRule, MessageStream};
use futures_util::StreamExt;
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, sync::Weak, time::Duration};

const SERVICE: &str = "org.kde.KWin";
const SCRIPTS: &str = "org.kde.kwin.Scripting";
const PATH: &str = "/org/eternalmonitor/Edge";
const INTERFACE: &str = "org.eternalmonitor.Edge";
const SCRIPT: &str = r#"
// A QPoint returned by QML is a live reference to the property.
function snapshot(p) { return { x: p.x, y: p.y }; }
let previous = snapshot(workspace.cursorPos);
workspace.cursorPosChanged.connect(function() {
    const old = previous;
    const p = workspace.cursorPos;
    previous = snapshot(p);
    const output = workspace.screenAt(p);
    if (!output) return;
    const g = output.geometry;
    if (p.x !== g.x && p.x !== g.x + g.width - 1 &&
        p.y !== g.y && p.y !== g.y + g.height - 1) return;
    callDBus("DESTINATION", "/org/eternalmonitor/Edge", "org.eternalmonitor.Edge",
             "Arrived", JSON.stringify([old.x, old.y, p.x, p.y, options.edgeBarrier || 0]));
});
"#;

struct SourceFile(PathBuf);
impl Drop for SourceFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(super) struct Crossing {
    runtime: tokio::runtime::Handle,
    bus: Connection,
    name: String,
    reader: tokio::task::JoinHandle<()>,
}

async fn unload(bus: &Connection, name: &str) {
    let args = (name,);
    let request = bus.call_method(
        Some(SERVICE),
        "/Scripting",
        Some(SCRIPTS),
        "unloadScript",
        &args,
    );
    let _ = tokio::time::timeout(Duration::from_millis(750), request).await;
}

impl Drop for Crossing {
    fn drop(&mut self) {
        self.reader.abort();
        self.runtime.block_on(unload(&self.bus, &self.name));
    }
}

async fn move_by(remote: &Remote, dx: i32, dy: i32) -> Result<(), Error> {
    if let Some(eis) = remote.eis.get() {
        return eis.relative(dx, dy);
    }
    remote
        .api
        .notify_pointer_motion(&remote.session, dx.into(), dy.into())
        .await?;
    Ok(())
}

async fn listen(
    bus: Connection,
    mut messages: MessageStream,
    remote: Weak<Remote>,
    target: Display,
    input: crate::input::linux::Channel,
) {
    while let Some(Ok(message)) = messages.next().await {
        let _ = bus.reply(&message.header(), &()).await;
        let Ok(json) = message.body().deserialize::<String>() else {
            continue;
        };
        let Ok([old_x, old_y, x, y, barrier]) = serde_json::from_str::<[i32; 5]>(&json) else {
            continue;
        };
        let Some(((cx, cy), (tx, ty))) = target.layout.route(&target.name, (old_x, old_y), (x, y))
        else {
            continue;
        };
        let Some(remote) = remote.upgrade() else {
            break;
        };
        let Some(screen) = target.layout.screen(&target.name) else {
            continue;
        };
        if !input.local_pointer_at(screen, (x, y)) || crate::input::linux::locked() {
            continue;
        }
        if let Err(error) = move_by(&remote, cx - x, cy - y).await {
            tracing::debug!(%error,"KDE declined motion along the screen edge");
            continue;
        }
        // KWin applies the user's edge resistance to relative input too.
        // Cross that distance without changing the global desktop setting.
        let cross = |d: i32| d + d.signum() * barrier.clamp(0, 1024);
        if let Err(error) = move_by(&remote, cross(tx - cx), cross(ty - cy)).await {
            tracing::debug!(%error,"KDE declined crossing to the neighbouring screen");
        }
    }
}

impl Crossing {
    pub fn start(
        portal: &Portal,
        target: &Display,
        input: &crate::input::linux::Channel,
    ) -> Result<Self, Error> {
        let remote = portal
            .controls()
            .ok_or("Allow pointer input to ease cursor crossing")?;
        let runtime = portal.runtime.handle().clone();
        let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("Missing desktop runtime folder")?;
        let name = format!(
            "eternal-monitor-{}-{}",
            std::process::id(),
            crate::clock::host_now_us()
        );
        portal.runtime.block_on(async {
            let bus = Connection::session().await?;
            let owner: String = bus
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "GetNameOwner",
                    &(SERVICE,),
                )
                .await?
                .body()
                .deserialize()?;
            let destination = bus
                .unique_name()
                .ok_or("KWin needs a desktop bus")?
                .as_str();
            let rules = MatchRule::builder()
                .msg_type(Type::MethodCall)
                .sender(owner.as_str())?
                .destination(destination)?
                .path(PATH)?
                .interface(INTERFACE)?
                .member("Arrived")?
                .build();
            let stream = MessageStream::for_match_rule(rules, &bus, Some(32)).await?;
            let path = PathBuf::from(dir).join(format!("{name}.js"));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            let source = SourceFile(path);
            file.write_all(SCRIPT.replace("DESTINATION", destination).as_bytes())?;
            drop(file);
            let start = async {
                let id: i32 = bus
                    .call_method(
                        Some(SERVICE),
                        "/Scripting",
                        Some(SCRIPTS),
                        "loadScript",
                        &(
                            source.0.to_str().ok_or("Invalid desktop runtime path")?,
                            &name,
                        ),
                    )
                    .await?
                    .body()
                    .deserialize()?;
                if id < 0 {
                    return Err::<_, Error>("KWin did not accept the cursor script".into());
                }
                let path = format!("/Scripting/Script{id}");
                bus.call_method(
                    Some(SERVICE),
                    path.as_str(),
                    Some("org.kde.kwin.Script"),
                    "run",
                    &(),
                )
                .await?;
                Ok(())
            };
            if let Err(error) = tokio::time::timeout(Duration::from_secs(2), start)
                .await
                .map_err(Error::from)
                .and_then(|v| v)
            {
                unload(&bus, &name).await;
                return Err(error);
            }
            let reader = tokio::spawn(listen(
                bus.clone(),
                stream,
                remote,
                target.clone(),
                input.clone(),
            ));
            Ok(Self {
                runtime,
                bus,
                name,
                reader,
            })
        })
    }
}
