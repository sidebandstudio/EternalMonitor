//! The camera DLL against the host's own memory, as Windows' camera service
//! uses it, but loaded here: nothing is registered and no camera is made.
#![cfg(windows)]

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use eternal_camera::{still, DllGetClassObject};
use eternal_host::camera::pc_camera::{remove, PcCamera};
use eternal_host::camera::Programs;
use eternal_wire::camera::feed::{CAMERA_NAME, CLASS_ID, SIZES, USER_ATTRIBUTE};
use windows::core::{Interface, GUID, HSTRING, PWSTR};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaSource, IMFSampleAllocatorControl, IMFSourceReader,
    IMFVideoSampleAllocatorEx, MFCreateAttributes, MFCreateSourceReaderFromMediaSource,
    MFCreateVideoSampleAllocatorEx, MFEnumDeviceSources, MFStartup, MFSTARTUP_FULL,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, IClassFactory, COINIT_MULTITHREADED};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const LONG_ENOUGH: Duration = Duration::from_secs(20);

/// The memory's name is the user's, so one test at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A program that shows the camera.
struct Program {
    source: IMFMediaSource,
    reader: IMFSourceReader,
}

impl Program {
    fn new(user: &str) -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let mut factory = std::ptr::null_mut();
            DllGetClassObject(
                &GUID::from_u128(CLASS_ID),
                &IClassFactory::IID,
                &mut factory,
            )
            .unwrap();
            let factory = IClassFactory::from_raw(factory);
            let activate: IMFActivate = factory.CreateInstance(None).unwrap();
            activate
                .SetString(&GUID::from_u128(USER_ATTRIBUTE), &HSTRING::from(user))
                .unwrap();
            let source: IMFMediaSource = activate.ActivateObject().unwrap();
            let mut allocator = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut allocator)
                .unwrap();
            let allocator = IMFVideoSampleAllocatorEx::from_raw(allocator.cast());
            source
                .cast::<IMFSampleAllocatorControl>()
                .unwrap()
                .SetDefaultAllocator(0, &allocator)
                .unwrap();
            Self::with(source)
        }
    }

    fn with(source: IMFMediaSource) -> Self {
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, None) }.unwrap();
        Self { source, reader }
    }

    /// Through Windows' list of cameras and its camera service.
    fn listed() -> Option<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1).unwrap();
            let attributes = attributes.unwrap();
            attributes
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .unwrap();
            let (mut list, mut count) = (std::ptr::null_mut(), 0);
            MFEnumDeviceSources(&attributes, &mut list, &mut count).unwrap();
            let cameras = std::slice::from_raw_parts_mut(list, count as usize);
            let named = cameras.iter_mut().filter_map(Option::take).find(|camera| {
                let mut name = PWSTR::null();
                let key = &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME;
                camera
                    .GetAllocatedString(key, &mut name, &mut 0)
                    .is_ok_and(|()| name.to_string().unwrap().starts_with(CAMERA_NAME))
            })?;
            Some(Self::with(named.ActivateObject().unwrap()))
        }
    }

    /// Also while it runs, as programs do.
    fn choose(&self, size: usize) {
        unsafe {
            let kind = self.reader.GetNativeMediaType(VIDEO, size as u32).unwrap();
            self.reader.SetCurrentMediaType(VIDEO, None, &kind).unwrap();
        }
    }

    /// The next picture, without padding.
    fn picture(&self) -> Vec<u8> {
        let until = Instant::now() + LONG_ENOUGH;
        while Instant::now() < until {
            let (mut flags, mut sample) = (0, None);
            unsafe {
                self.reader
                    .ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .unwrap();
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer().unwrap();
                let (mut start, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut start, None, Some(&mut length)).unwrap();
                let bytes = std::slice::from_raw_parts(start, length as usize).to_vec();
                buffer.Unlock().unwrap();
                return bytes;
            }
        }
        panic!("no picture came");
    }

    fn sees(&self, what: &str, mut wanted: impl FnMut(&[u8]) -> bool) {
        let until = Instant::now() + LONG_ENOUGH;
        while !wanted(&self.picture()) {
            assert!(Instant::now() < until, "the program never saw {what}");
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        unsafe { self.source.Shutdown().unwrap() };
    }
}

#[test]
fn without_the_app_every_size_shows_the_still_picture() {
    let program = Program::new("nobody");
    for size in [2, 0, 1] {
        program.choose(size);
        let still = still::picture(SIZES[size]);
        for _ in 0..3 {
            assert!(program.picture() == still, "size {size}");
        }
    }
}

#[test]
fn the_apps_pictures_arrive_and_go() {
    let _alone = alone();
    let mut camera = PcCamera::without_windows_camera().unwrap();
    let program = Program::new(&PcCamera::user());
    for size in [0, 2, 1] {
        program.choose(size);
        let still = still::picture(SIZES[size]);
        program.sees("the still picture", |bytes| bytes == still);
        assert_eq!(camera.wanted(), Some(size));

        for light in [60, 200] {
            camera.show(size, &mut |to| to.fill(light));
            program.sees("the app's picture", |bytes| {
                bytes.iter().all(|b| *b == light)
            });
        }
        // The same picture again, so that the program doesn't wait.
        assert!(program.picture().iter().all(|b| *b == 200));

        camera.clear();
        assert!(program.picture() == still, "taken back at once");
    }
    drop(program);
    let until = Instant::now() + LONG_ENOUGH;
    while camera.wanted().is_some() {
        assert!(Instant::now() < until, "the wish never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A program that began before the app gets its pictures too, and those of the
/// next run of the app.
#[test]
fn the_app_may_come_later_and_come_again() {
    let _alone = alone();
    let program = Program::new(&PcCamera::user());
    program.choose(2);
    let still = still::picture(SIZES[2]);
    assert!(program.picture() == still);
    for light in [70, 90] {
        let mut camera = PcCamera::without_windows_camera().unwrap();
        program.sees("the app's picture", |bytes| {
            camera.show(2, &mut |to| to.fill(light));
            bytes.iter().all(|b| *b == light)
        });
        drop(camera);
        program.sees("the still picture", |bytes| bytes == still);
    }
}

/// The whole way, through Windows' camera service. It needs the DLL to be
/// registered, and leaves no camera behind.
#[test]
#[ignore = "makes a camera on this PC; run it by hand where Setup installed the DLL"]
fn a_program_finds_the_camera_in_windows_list() {
    let _alone = alone();
    let mut camera = PcCamera::open().unwrap();
    let start = Instant::now();
    let program = loop {
        match Program::listed() {
            Some(program) => break program,
            None => assert!(start.elapsed() < LONG_ENOUGH, "it is not in the list"),
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    eprintln!("opened after {:?}", start.elapsed());
    for size in [0, 2, 1] {
        let start = Instant::now();
        program.choose(size);
        let still = still::picture(SIZES[size]);
        program.sees("the still picture", |bytes| bytes == still);
        eprintln!("size {size} after {:?}", start.elapsed());
        program.sees("the app's picture", |bytes| {
            camera.show(size, &mut |to| to.fill(90));
            bytes.iter().all(|b| *b == 90)
        });
        assert_eq!(camera.wanted(), Some(size));
        camera.clear();
    }

    // The app ends and starts again, while the program goes on.
    drop(camera);
    let still = still::picture(SIZES[1]);
    program.sees("the still picture", |bytes| bytes == still);
    let start = Instant::now();
    let mut camera = PcCamera::open().unwrap();
    eprintln!("the app's next start took {:?}", start.elapsed());
    program.sees("the next app's picture", |bytes| {
        camera.show(1, &mut |to| to.fill(120));
        bytes.iter().all(|b| *b == 120)
    });
    drop(program);

    remove().unwrap();
    let start = Instant::now();
    while Program::listed().is_some() {
        assert!(start.elapsed() < LONG_ENOUGH, "it is still in the list");
        std::thread::sleep(Duration::from_millis(100));
    }
}
