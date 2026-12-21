//! In-process links to browsers.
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
//! nobody owns them is dropped, as on USB.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use tokio::sync::mpsc;

use super::link::{LinkId, PeerId};
use super::usb::LinkEvent;

/// The name of the browser viewer's threads. A panic there ends one
/// browser's connection, not the stream (`crate::startup`).
pub const THREAD: &str = "browser-viewer";

/// Access units that may wait for a browser: 50 ms at 60 fps. They only wait
/// while its task is busy, so more would be delay.
const VIDEO_QUEUE: usize = 3;
/// Control and audio datagrams that may wait for a browser.
const MESSAGE_QUEUE: usize = 64;
/// Datagrams from every browser that may wait for the transport. A browser
/// that sends faster than the transport takes them waits.
const INBOUND_QUEUE: usize = 64;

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
pub struct BrowserLinks(Mutex<Links>);

#[derive(Default)]
struct Links {
    open: HashMap<u32, Outbound>,
    last_id: u32,
    owner: Option<Owner>,
    last_owner: u64,
}

/// The transport's side of one link.
struct Outbound {
    messages: mpsc::Sender<Vec<u8>>,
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
        let (messages_tx, messages) = mpsc::channel(MESSAGE_QUEUE);
        let (video_tx, video) = mpsc::channel(VIDEO_QUEUE);
        let mut links = self.0.lock();
        links.last_id = links.last_id.wrapping_add(1);
        let id = links.last_id;
        links.open.insert(
            id,
            Outbound {
                messages: messages_tx,
                video: video_tx,
            },
        );
        BrowserLink {
            id,
            links: Arc::clone(self),
            messages,
            video,
        }
    }

    /// Makes the caller the one that serves the links, in place of the last.
    pub fn serve(self: &Arc<Self>) -> BrowserPort {
        let (inbound_tx, inbound) = mpsc::channel(INBOUND_QUEUE);
        let (closed_tx, closed) = mpsc::unbounded_channel();
        let mut links = self.0.lock();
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
    messages: mpsc::Receiver<Vec<u8>>,
    video: mpsc::Receiver<AccessUnit>,
}

impl BrowserLink {
    pub fn peer(&self) -> PeerId {
        PeerId::browser(self.id)
    }

    /// Sends one control datagram to the transport.
    pub async fn send(&self, datagram: Vec<u8>) {
        let inbound = self
            .links
            .0
            .lock()
            .owner
            .as_ref()
            .map(|owner| owner.inbound.clone());
        if let Some(inbound) = inbound {
            let _ = inbound.send((self.peer(), datagram)).await;
        }
    }

    /// The next control or audio datagram, or picture, for the browser.
    /// Cancel safe. Datagrams go first: they are small and few.
    pub async fn receive(&mut self) -> Outgoing {
        // The senders live in the open links until this link is dropped.
        tokio::select! {
            biased;
            Some(datagram) = self.messages.recv() => Outgoing::Datagram(datagram),
            Some(picture) = self.video.recv() => Outgoing::Picture(picture),
            else => std::future::pending().await,
        }
    }
}

/// What the transport sends a browser.
pub enum Outgoing {
    Datagram(Vec<u8>),
    Picture(AccessUnit),
}

impl Drop for BrowserLink {
    fn drop(&mut self) {
        let mut links = self.links.0.lock();
        links.open.remove(&self.id);
        if let Some(owner) = &links.owner {
            let _ = owner.closed.send(LinkId::Browser { id: self.id });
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
        let links = self.links.0.lock();
        let link = links.open.get(&id).ok_or_else(closed)?;
        link.messages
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
        let links = self.links.0.lock();
        let link = links.open.get(&id).ok_or_else(closed)?;
        match link.video.try_send(picture) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(closed()),
        }
    }
}

impl Drop for BrowserPort {
    fn drop(&mut self) {
        let mut links = self.links.0.lock();
        if links
            .owner
            .as_ref()
            .is_some_and(|owner| owner.token == self.token)
        {
            links.owner = None;
        }
    }
}

fn closed() -> io::Error {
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
        assert!(matches!(link.receive().await, Outgoing::Datagram(bytes) if bytes == [9]));
        let Outgoing::Picture(received) = link.receive().await else {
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
                matches!(link.receive().await, Outgoing::Picture(unit) if unit.frame_seq == seq)
            );
        }
        assert!(link.video.try_recv().is_err());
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
        assert!(matches!(link.receive().await, Outgoing::Datagram(bytes) if bytes == [6]));

        drop(second);
        link.send(vec![7]).await; // Nobody serves the links: dropped.
        let mut third = links.serve();
        link.send(vec![8]).await;
        assert!(matches!(
            third.receive().await,
            LinkEvent::Datagram(_, bytes) if bytes == [8]
        ));
    }
}
