//! An opt-in PipeWire video source. Track actual links to the node so
//! camera requests and per-viewer approval use the shared camera service.
//! Viewers choose one of the sizes the Windows camera offers, and the
//! device is asked for that size through the same wishes. A node that
//! PipeWire ends has no viewers at once, and is made again under its name.
mod source;
#[cfg(test)]
pub(super) mod tests;

use super::{Problem, Program, Programs, Taken, SIZES};
use source::{Picture, Source};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How long a node that stopped waits before it is made again, and between
/// tries.
const RETRY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Graph {
    connection: u64,
    nodes: HashMap<u32, (String, Program)>,
    links: HashMap<u32, (u32, u32)>,
}

impl Graph {
    // The daemon can restart (and reuse every serial) while the service
    // still remembers the previous viewer's approval.
    fn connected() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            connection: NEXT.fetch_add(1, Ordering::Relaxed),
            ..Self::default()
        }
    }

    fn node(&mut self, id: u32, name: &str, serial: &str, app: Option<&str>) {
        let Ok(serial) = serial.parse::<u64>() else {
            self.nodes.remove(&id);
            return;
        };
        // Only the application's public label goes in the question. A node
        // name or media title can include a path or the name of a document.
        // Two viewers with the same label still need separate approvals.
        let program = Program {
            id: format!("pw-{}-{serial}", self.connection),
            name: app
                .filter(|s| !s.contains(['/', '\\']))
                .map(eternal_wire::name::of_program)
                .filter(|s| !s.is_empty()),
            file: None,
        };
        self.nodes.insert(id, (name.into(), program));
    }
    fn link(&mut self, id: u32, output: u32, input: u32) {
        self.links.insert(id, (output, input));
    }
    /// The object is gone, or a link failed and carries no pictures.
    fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.links.remove(&id);
    }
    fn consumers(&self, source: u32) -> Vec<Program> {
        let mut readers = Vec::new();
        for (from, to) in self.links.values() {
            // One unknown reader means nobody receives live pictures.
            // Link info can arrive before one of its end points does.
            if *from == u32::MAX {
                return Vec::new();
            }
            if *from != source {
                continue;
            }
            let Some((_, program)) = self.nodes.get(to) else {
                return Vec::new();
            };
            readers.push(program.clone());
        }
        readers.sort_by(|a, b| a.id.cmp(&b.id));
        readers.dedup_by(|a, b| a.id == b.id);
        readers
    }
}

pub struct LinuxCamera {
    source: Source,
    /// The viewers and their size, as the service last heard of them.
    requested: Vec<Program>,
    size: Option<usize>,
    /// Memory for the next picture.
    spare: Vec<u8>,
    /// When to make the node again, while it is stopped.
    retry_at: Option<Instant>,
}

/// The node's name in PipeWire.
fn node_name() -> String {
    format!("eternal-camera-{}", std::process::id())
}

impl LinuxCamera {
    pub fn open() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self::with(Source::open(node_name())?))
    }

    fn with(source: Source) -> Self {
        Self {
            source,
            requested: vec![],
            size: None,
            spare: vec![],
            retry_at: None,
        }
    }

    /// Makes a node that stopped again, a little later. The old one is gone
    /// from PipeWire before the new one takes its name.
    fn recover(&mut self) {
        let Some(error) = self.source.shared.lock().error.clone() else {
            return;
        };
        let now = Instant::now();
        let retry_at = *self.retry_at.get_or_insert_with(|| {
            tracing::warn!(%error, "The PipeWire camera stopped");
            now + RETRY
        });
        if now < retry_at {
            return;
        }
        match self.source.restart() {
            Ok(()) => {
                tracing::info!("The PipeWire camera is back");
                self.retry_at = None;
            }
            Err(error) => {
                tracing::debug!(%error, "The PipeWire camera can't start again yet");
                self.retry_at = Some(now + RETRY);
            }
        }
    }

    /// Whether the viewers and their size are still those of the last
    /// [`Programs::wanted`].
    fn is_current(&self, shared: &source::Shared) -> bool {
        !self.requested.is_empty() && shared.size == self.size && shared.viewers == self.requested
    }
}

impl Programs for LinuxCamera {
    fn wanted(&mut self) -> Option<Taken> {
        self.recover();
        // A node that stopped has no viewers.
        let shared = self.source.shared.lock();
        self.requested.clone_from(&shared.viewers);
        // A viewer that hasn't chosen a size yet takes no pictures.
        self.size = shared.size.filter(|_| !shared.viewers.is_empty());
        drop(shared);
        Some(Taken {
            size: self.size?,
            at: Instant::now(),
            programs: self.requested.clone(),
        })
    }
    fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8])) {
        let generation = {
            let mut shared = self.source.shared.lock();
            if self.size != Some(size) || !self.is_current(&shared) {
                shared.revoke();
                return;
            }
            shared.revoked
        };
        let wanted = SIZES[size];
        self.spare.resize(wanted.bytes(), 0);
        // What draw leaves out is black, never an older picture.
        source::black(&mut self.spare, wanted);
        draw(&mut self.spare);
        let picture = Picture {
            size,
            at: Instant::now(),
            pixels: std::mem::take(&mut self.spare),
        };
        let mut shared = self.source.shared.lock();
        // Another viewer may have come while this drew.
        if generation == shared.revoked && self.is_current(&shared) {
            if let Some(old) = shared.picture.replace(picture) {
                self.spare = old.pixels;
            }
        } else {
            shared.revoke();
            self.spare = picture.pixels;
        }
    }
    fn say(&mut self, _: usize, _: &'static str) {
        self.clear()
    }
    fn clear(&mut self) {
        self.source.shared.lock().revoke();
    }
}

pub(super) fn make(on: bool) -> Result<Option<LinuxCamera>, Problem> {
    if !on {
        return Ok(None);
    }
    LinuxCamera::open().map(Some).map_err(|e| {
        tracing::warn!(error=%e,"Cannot provide a PipeWire camera");
        Problem::PipeWire
    })
}
