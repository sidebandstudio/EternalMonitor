//! An opt-in PipeWire video source. Track actual links to the node so
//! camera requests and per-viewer approval use the shared camera service.
use super::{Problem, Program, Programs, Taken, SIZES};
use gstreamer_app::{gst, prelude::*, AppSrc};
use parking_lot::Mutex;
use serde_json::Value;
use std::{
    collections::HashMap,
    io::BufReader,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Instant,
};

#[derive(Default)]
struct Graph {
    nodes: HashMap<u64, (String, String)>,
    links: HashMap<u64, (u64, u64)>,
}

impl Graph {
    fn update(&mut self, objects: &[Value]) {
        for item in objects {
            let Some(id) = item["id"].as_u64() else {
                continue;
            };
            let info = &item["info"];
            if info.is_null() {
                self.nodes.remove(&id);
                self.links.remove(&id);
                continue;
            }
            let props = &info["props"];
            match item["type"].as_str() {
                Some("PipeWire:Interface:Node") => {
                    if let (Some(name), Some(serial)) =
                        (props["node.name"].as_str(), props["object.serial"].as_u64())
                    {
                        self.nodes.insert(id, (name.into(), format!("pw-{serial}")));
                    }
                }
                Some("PipeWire:Interface:Link") => {
                    if let (Some(out), Some(input)) = (
                        info["output-node-id"].as_u64(),
                        info["input-node-id"].as_u64(),
                    ) {
                        self.links.insert(id, (out, input));
                    }
                }
                _ => (),
            }
        }
    }
    fn consumers(&self, source: &str) -> Vec<Program> {
        let mut readers = Vec::new();
        for (from, to) in self.links.values() {
            if self.nodes.get(from).is_some_and(|(name, _)| name == source) {
                if let Some((_, id)) = self.nodes.get(to) {
                    readers.push(Program {
                        id: id.clone(),
                        name: Some("PipeWire camera viewer".into()),
                        file: None,
                    });
                }
            }
        }
        readers.sort_by(|a, b| a.id.cmp(&b.id));
        readers.dedup_by(|a, b| a.id == b.id);
        readers
    }
}

pub struct LinuxCamera {
    pipeline: gst::Pipeline,
    feed: AppSrc,
    watcher: Child,
    viewers: Arc<Mutex<Vec<Program>>>,
    black: gst::Buffer,
    requested: Vec<Program>,
}

impl LinuxCamera {
    pub fn open() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        gst::init()?;
        let name = format!("eternal-camera-{}", std::process::id());
        let pipeline=gst::parse::launch(&format!(
            "appsrc name=frames is-live=true format=time do-timestamp=true max-buffers=1 leaky-type=downstream caps=video/x-raw,format=NV12,width=1920,height=1080,framerate=30/1,colorimetry=bt709 ! videoconvert ! pipewiresink sync=false mode=provide stream-properties=\"props,media.class=Video/Source,node.name={name},node.description=EternalMonitor,media.role=Camera\""
        ))?.downcast::<gst::Pipeline>().map_err(|_|"Missing camera pipeline")?;
        let feed = pipeline
            .by_name("frames")
            .and_then(|e| e.downcast::<AppSrc>().ok())
            .ok_or("Missing camera input")?;
        let mut watcher = Command::new("pw-dump")
            .args(["-m", "-N"])
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = watcher.stdout.take().ok_or("No PipeWire monitor")?;
        let mut black = vec![128; SIZES[0].bytes()];
        black[..1920 * 1080].fill(16);
        let mut camera = Self {
            pipeline,
            feed,
            watcher,
            viewers: Arc::default(),
            requested: vec![],
            black: gst::Buffer::from_mut_slice(black),
        };
        let viewers = camera.viewers.clone();
        std::thread::Builder::new()
            .name("camera-links".into())
            .spawn(move || {
                let mut graph = Graph::default();
                let data = serde_json::Deserializer::from_reader(BufReader::new(stdout))
                    .into_iter::<Vec<Value>>();
                for items in data.map_while(Result::ok) {
                    graph.update(&items);
                    *viewers.lock() = graph.consumers(&name);
                }
                viewers.lock().clear();
            })?;
        camera.pipeline.set_state(gst::State::Playing)?;
        camera.clear();
        Ok(camera)
    }
}

impl Programs for LinuxCamera {
    fn wanted(&mut self) -> Option<Taken> {
        let programs = self.viewers.lock().clone();
        self.requested.clone_from(&programs);
        (!programs.is_empty()).then(|| Taken {
            size: 0,
            at: Instant::now(),
            programs,
        })
    }
    fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8])) {
        if size != 0 || self.requested.is_empty() || self.requested != *self.viewers.lock() {
            self.clear();
            return;
        }
        let mut data = vec![0; SIZES[0].bytes()];
        draw(&mut data);
        let _ = self.feed.push_buffer(gst::Buffer::from_mut_slice(data));
    }
    fn say(&mut self, _: usize, _: &'static str) {
        self.clear()
    }
    fn clear(&mut self) {
        let _ = self.feed.push_buffer(self.black.copy());
    }
}

impl Drop for LinuxCamera {
    fn drop(&mut self) {
        let _ = self.watcher.kill();
        let _ = self.watcher.wait();
        let _ = self.pipeline.set_state(gst::State::Null);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    #[ignore = "requires an isolated PipeWire instance"]
    fn connected_viewer_receives_only_requested_frames() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
        let mut camera = LinuxCamera::open().unwrap();
        let viewer=gst::parse::launch("pipewiresrc autoconnect=false stream-properties=\"props,node.name=em-test-viewer\" ! video/x-raw,format=NV12 ! appsink name=view max-buffers=1 drop=true sync=false").unwrap().downcast::<gst::Pipeline>().unwrap();
        let sink = viewer
            .by_name("view")
            .unwrap()
            .downcast::<gstreamer_app::AppSink>()
            .unwrap();
        // pipewiresrc can wait for negotiation inside set_state. Link
        // concurrently, as a desktop session manager would.
        let connector = std::thread::spawn(|| {
            let port = format!("eternal-camera-{}:capture_1", std::process::id());
            (0..150).any(|attempt| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let out = Command::new("pw-link")
                    .args([&port, "em-test-viewer:input_1"])
                    .output()
                    .unwrap();
                if attempt == 149 {
                    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
                }
                out.status.success()
            })
        });
        viewer.set_state(gst::State::Playing).unwrap();
        assert!(
            connector.join().unwrap(),
            "The camera and viewer ports did not connect"
        );
        let wait = || std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            (0..60).any(|_| {
                wait();
                camera.wanted().is_some()
            }),
            "PipeWire viewer missing"
        );
        let white = (0..60).any(|_| {
            camera.show(0, &mut |pixels| pixels[..1920 * 1080].fill(235));
            sink.try_pull_sample(gst::ClockTime::from_mseconds(50))
                .is_some_and(|s| s.buffer().unwrap().map_readable().unwrap()[0] == 235)
        });
        viewer.set_state(gst::State::Null).unwrap();
        assert!(white, "The viewer did not receive a white frame");
        assert!((0..60).any(|_| {
            wait();
            camera.wanted().is_none()
        }));
        camera.show(0, &mut |_| panic!("camera with no viewer"));
    }
    #[test]
    fn permission_follows_a_reader_and_never_a_reused_node_number() {
        let mut g = Graph::default();
        let node = |id, name, serial| json!({"id":id,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":name,"object.serial":serial}}});
        g.update(&[node(8,"source",88),node(9,"reader",99),json!({"id":17,"type":"PipeWire:Interface:Link","info":{"output-node-id":8,"input-node-id":9}})]);
        assert_eq!(g.consumers("source")[0].id, "pw-99");
        g.update(&[json!({"id":9,"info":null})]);
        assert!(g.consumers("source").is_empty());
        g.update(&[node(9, "reader", 101)]);
        assert_eq!(g.consumers("source")[0].id, "pw-101");
        g.update(&[json!({"id":17,"info":null})]);
        assert!(g.consumers("source").is_empty());
    }
}
