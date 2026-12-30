//! In-process links to browsers, built with the `browser-viewer` feature.
//!
//! The browser viewer (`crate::browser`) speaks WebRTC to a browser and, for
//! it, this link to the transport. The session sees a client like any other:
//! its HELLO2, pings, reports, input and goodbye arrive as control datagrams,
//! and answers, heartbeats and audio leave as datagrams too. Only video
//! differs: it leaves as whole access units, because the browser's own
//! packets are made, repaired and paced past this link.
//!
//! Links outlive pipeline generations, as USB tunnels do. Whichever owns the
//! stream port (a generation's transport, or the standby responder between
//! two) borrows the open links while it runs. What a browser sends while
//! nobody owns them is dropped, as on USB, except that its link closed.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use eternal_wire::v2::{classify, Classified};
use parking_lot::Mutex;
use tokio::sync::mpsc;

use super::link::{LinkId, PeerId};
use super::usb::LinkEvent;

/// What may wait for a browser while its task is busy, each kind on its own
/// so that audio and pictures never hold up or push out control datagrams.
/// Three pictures are 50 ms at 60 fps, three audio packets 60 ms.
const CONTROL_QUEUE: usize = 64;
const AUDIO_QUEUE: usize = 3;
const VIDEO_QUEUE: usize = 3;
/// Datagrams from every browser that may wait for the transport.
const INBOUND_QUEUE: usize = 64;
/// How long a browser's task waits for room in it. A transport that takes
/// longer is stuck, and another will take its place.
const INBOUND_LIMIT: Duration = Duration::from_millis(500);

/// One encoded picture, as the transport numbers it on the wire.
pub struct AccessUnit {
    pub session_id: u32,
    pub stream_epoch: u32,
    /// Contiguous within an epoch, so a gap is a picture this link dropped.
    pub frame_seq: u32,
    pub is_keyframe: bool,
    pub captured: Instant,
    /// Annex B.
    pub data: Vec<u8>,
}

/// Every open browser link, and who serves them now.
#[derive(Default)]
pub struct BrowserLinks {
    inner: Mutex<Links>,
    /// Only the hosted viewer supplies pairing controls. The local test
    /// server never offers itself to the window as a way to pair.
    pub controls: OnceLock<Box<dyn Fn(BrowserAction) -> BrowserState + Send + Sync>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BrowserAction {
    Read,
    Enable(bool),
    Begin,
    /// Whether the open invitation allows control.
    Control(bool),
    Close,
    Cancel,
    Disconnect,
}

/// A snapshot for the window. An open invitation is short lived and
/// should never be logged or saved with settings.
pub enum BrowserState {
    Unavailable,
    PairingOff,
    Ready,
    Connected(String),
    Invite {
        address: String,
        code: String,
        qr: String,
        remaining: Duration,
        control: bool,
    },
}

#[derive(Default)]
struct Links {
    open: HashMap<u32, Outbound>,
    last_id: u32,
    owner: Option<Owner>,
    last_owner: u64,
    /// Links that closed while nobody served them, for the next owner.
    closed: Vec<LinkId>,
}

/// The transport's side of one link.
struct Outbound {
    control: mpsc::Sender<Vec<u8>>,
    audio: mpsc::Sender<Vec<u8>>,
    video: mpsc::Sender<AccessUnit>,
}

struct Owner {
    token: u64,
    inbound: mpsc::Sender<(PeerId, Vec<u8>)>,
    /// Unbounded, so a link can say it closed as it is dropped: one each.
    closed: mpsc::UnboundedSender<LinkId>,
}

impl BrowserLinks {
    /// A new link for one browser.
    pub fn open(self: &Arc<Self>) -> BrowserLink {
        let (control_tx, control) = mpsc::channel(CONTROL_QUEUE);
        let (audio_tx, audio) = mpsc::channel(AUDIO_QUEUE);
        let (video_tx, video) = mpsc::channel(VIDEO_QUEUE);
        let mut links = self.inner.lock();
        links.last_id = links.last_id.wrapping_add(1);
        let id = links.last_id;
        links.open.insert(
            id,
            Outbound {
                control: control_tx,
                audio: audio_tx,
                video: video_tx,
            },
        );
        BrowserLink {
            id,
            links: Arc::clone(self),
            control,
            media: MediaQueue { audio, video },
        }
    }

    /// Makes the caller the one that serves the links, in place of the last.
    pub fn serve(self: &Arc<Self>) -> BrowserPort {
        let (inbound_tx, inbound) = mpsc::channel(INBOUND_QUEUE);
        let (closed_tx, closed) = mpsc::unbounded_channel();
        let mut links = self.inner.lock();
        for link in links.closed.drain(..) {
            let _ = closed_tx.send(link);
        }
        links.last_owner += 1;
        let token = links.last_owner;
        links.owner = Some(Owner {
            token,
            inbound: inbound_tx,
            closed: closed_tx,
        });
        BrowserPort {
            token,
            links: Arc::clone(self),
            inbound,
            closed,
        }
    }
}

/// A browser's side of its link. Dropping it closes the link.
pub struct BrowserLink {
    id: u32,
    links: Arc<BrowserLinks>,
    /// Control datagrams for the browser. The channel stays open as long as
    /// this link does, as do the ones in `media`.
    pub control: mpsc::Receiver<Vec<u8>>,
    pub media: MediaQueue,
}

/// Audio and pictures for a browser.
pub struct MediaQueue {
    audio: mpsc::Receiver<Vec<u8>>,
    video: mpsc::Receiver<AccessUnit>,
}

pub enum Media {
    /// An audio datagram.
    Audio(Vec<u8>),
    Picture(AccessUnit),
}

impl MediaQueue {
    /// Cancel safe. Audio goes first: it is small, and late sooner.
    pub async fn next(&mut self) -> Media {
        tokio::select! {
            biased;
            Some(datagram) = self.audio.recv() => Media::Audio(datagram),
            Some(picture) = self.video.recv() => Media::Picture(picture),
            else => std::future::pending().await,
        }
    }
}

impl BrowserLink {
    pub fn peer(&self) -> PeerId {
        PeerId::browser(self.id)
    }

    /// Sends one control datagram to the transport.
    pub async fn send(&self, datagram: Vec<u8>) {
        let inbound = self
            .links
            .inner
            .lock()
            .owner
            .as_ref()
            .map(|owner| owner.inbound.clone());
        if let Some(inbound) = inbound {
            let _ = inbound
                .send_timeout((self.peer(), datagram), INBOUND_LIMIT)
                .await;
        }
    }
}

impl Drop for BrowserLink {
    fn drop(&mut self) {
        let link = LinkId::Browser { id: self.id };
        let mut links = self.links.inner.lock();
        links.open.remove(&self.id);
        let told = links
            .owner
            .as_ref()
            .is_some_and(|owner| owner.closed.send(link).is_ok());
        if !told {
            links.closed.push(link);
        }
    }
}

/// The transport's side of every link, while it owns them.
pub struct BrowserPort {
    token: u64,
    links: Arc<BrowserLinks>,
    inbound: mpsc::Receiver<(PeerId, Vec<u8>)>,
    closed: mpsc::UnboundedReceiver<LinkId>,
}

impl BrowserPort {
    /// The next datagram from a browser, or a link that closed. Cancel safe.
    /// Datagrams go first, so a goodbye is heard before its link closes.
    pub async fn receive(&mut self) -> LinkEvent {
        tokio::select! {
            biased;
            Some((peer, datagram)) = self.inbound.recv() => LinkEvent::Datagram(peer, datagram),
            Some(link) = self.closed.recv() => LinkEvent::Closed(link),
            // Another owner took the links.
            else => std::future::pending().await,
        }
    }

    pub fn send(&self, id: u32, datagram: &[u8]) -> io::Result<()> {
        let links = self.links.inner.lock();
        let link = links.open.get(&id).ok_or_else(closed)?;
        let queue = match classify(datagram) {
            Classified::Audio { .. } => &link.audio,
            _ => &link.control,
        };
        queue
            .try_send(datagram.to_vec())
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    io::Error::new(io::ErrorKind::WouldBlock, "browser link queue full")
                }
                mpsc::error::TrySendError::Closed(_) => closed(),
            })
    }

    /// Queues one picture. A full queue drops it, never the ones before it,
    /// which still decode; the browser's side sees the gap in the numbers and
    /// asks for a keyframe.
    pub fn send_picture(&self, id: u32, picture: AccessUnit) -> io::Result<()> {
        let links = self.links.inner.lock();
        let link = links.open.get(&id).ok_or_else(closed)?;
        match link.video.try_send(picture) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(closed()),
        }
    }
}

impl Drop for BrowserPort {
    fn drop(&mut self) {
        let mut links = self.links.inner.lock();
        // A link that closed too late to be heard waits for the next owner.
        self.closed.close();
        while let Ok(link) = self.closed.try_recv() {
            links.closed.push(link);
        }
        if links
            .owner
            .as_ref()
            .is_some_and(|owner| owner.token == self.token)
        {
            links.owner = None;
        }
    }
}

pub(super) fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "browser link closed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(frame_seq: u32) -> AccessUnit {
        AccessUnit {
            session_id: 7,
            stream_epoch: 1,
            frame_seq,
            is_keyframe: frame_seq == 1,
            captured: Instant::now(),
            data: vec![0, 0, 0, 1, 0x65],
        }
    }

    #[tokio::test]
    async fn datagrams_and_whole_pictures_cross_the_link() {
        let links = Arc::new(BrowserLinks::default());
        let mut port = links.serve();
        let mut link = links.open();
        let PeerId {
            link: LinkId::Browser { id },
            addr: None,
            ..
        } = link.peer()
        else {
            panic!("a browser link names no address: {:?}", link.peer());
        };
        link.send(vec![1, 2, 3]).await;
        let LinkEvent::Datagram(peer, datagram) = port.receive().await else {
            panic!("expected the datagram");
        };
        assert_eq!((peer, datagram), (link.peer(), vec![1, 2, 3]));

        let unit = picture(1);
        let address = unit.data.as_ptr();
        port.send_picture(id, unit).unwrap();
        port.send(id, &[9]).unwrap();
        assert_eq!(link.control.recv().await.unwrap(), [9]);
        let Media::Picture(received) = link.media.next().await else {
            panic!("expected the picture");
        };
        assert_eq!(received.data.as_ptr(), address, "moved, not copied");
        assert!(port.send(id + 1, &[9]).is_err(), "no such link");
    }

    #[tokio::test]
    async fn a_full_queue_drops_the_newest_picture() {
        let links = Arc::new(BrowserLinks::default());
        let port = links.serve();
        let mut link = links.open();
        for seq in 1..=VIDEO_QUEUE as u32 + 2 {
            port.send_picture(1, picture(seq)).unwrap();
        }
        for seq in 1..=VIDEO_QUEUE as u32 {
            assert!(
                matches!(link.media.next().await, Media::Picture(unit) if unit.frame_seq == seq)
            );
        }
        assert!(link.media.video.try_recv().is_err());
    }

    /// However far behind its audio and pictures are.
    #[tokio::test]
    async fn control_datagrams_have_a_queue_of_their_own() {
        let links = Arc::new(BrowserLinks::default());
        let port = links.serve();
        let mut link = links.open();
        let audio = eternal_wire::v2::audio::AudioHeader {
            session_id: 7,
            stream_epoch: 1,
            audio_seq: 1,
            capture_ts_us: 0,
            discontinuity: false,
        }
        .encode(&[0xf8])
        .unwrap();
        for seq in 0..1000 {
            let sent = port.send(1, &audio);
            assert_eq!(sent.is_ok(), seq < AUDIO_QUEUE);
            port.send_picture(1, picture(seq as u32 + 1)).unwrap();
        }
        port.send(1, &[9]).unwrap();
        assert_eq!(link.control.try_recv().unwrap(), [9]);
        assert!(matches!(link.media.next().await, Media::Audio(_)));
    }

    /// The transport is stuck, or was replaced and never let go.
    #[tokio::test(start_paused = true)]
    async fn a_browser_never_waits_long_for_the_transport() {
        let links = Arc::new(BrowserLinks::default());
        let stuck = links.serve();
        let link = links.open();
        for _ in 0..INBOUND_QUEUE {
            link.send(vec![1]).await;
        }
        let started = tokio::time::Instant::now();
        link.send(vec![2]).await;
        assert_eq!(started.elapsed(), INBOUND_LIMIT);
        let mut next = links.serve();
        link.send(vec![3]).await;
        assert!(matches!(next.receive().await, LinkEvent::Datagram(_, bytes) if bytes == [3]));
        drop(stuck);
    }

    #[tokio::test]
    async fn a_goodbye_is_heard_before_its_link_closes() {
        let links = Arc::new(BrowserLinks::default());
        let mut port = links.serve();
        let link = links.open();
        link.send(vec![1]).await;
        let id = link.peer().link;
        drop(link);
        assert!(matches!(
            port.receive().await,
            LinkEvent::Datagram(_, bytes) if bytes == [1]
        ));
        assert!(matches!(port.receive().await, LinkEvent::Closed(closed) if closed == id));
    }

    /// A pipeline restart hands the links from one owner to the next.
    #[tokio::test]
    async fn links_stay_open_from_one_owner_to_the_next() {
        let links = Arc::new(BrowserLinks::default());
        let first = links.serve();
        let mut link = links.open();
        let mut second = links.serve();
        // The old owner lets go after the new one took over.
        drop(first);
        link.send(vec![5]).await;
        assert!(matches!(
            second.receive().await,
            LinkEvent::Datagram(peer, _) if peer == link.peer()
        ));
        second.send(1, &[6]).unwrap();
        assert_eq!(link.control.recv().await.unwrap(), [6]);

        drop(second);
        link.send(vec![7]).await; // Nobody serves the links: dropped.
        let mut third = links.serve();
        link.send(vec![8]).await;
        assert!(matches!(
            third.receive().await,
            LinkEvent::Datagram(_, bytes) if bytes == [8]
        ));

        // Closed as the owner left, and closed while there was none.
        let other = links.open();
        let closed = [link.peer().link, other.peer().link];
        drop(link);
        drop(third);
        drop(other);
        let mut fourth = links.serve();
        for link in closed {
            assert!(matches!(fourth.receive().await, LinkEvent::Closed(gone) if gone == link));
        }
    }
}
