//! The camera DLL against the host's own memory, as Windows' camera service
//! uses it, but loaded here: nothing is registered and no camera is made.
#![cfg(windows)]

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use eternal_camera::{still, DllGetClassObject};
use eternal_host::camera::pc_camera::{remove, PcCamera};
use eternal_host::camera::Programs;
use eternal_wire::camera::feed::{
    feed_bytes, section_names, CAMERA_NAME, CLASS_ID, SIZES, USER_ATTRIBUTE,
};
use windows::core::{Interface, Result, GUID, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaSource, IMFSample, IMFSampleAllocatorControl, IMFSourceReader,
    IMFVideoSampleAllocatorEx, MFCreateAttributes, MFCreateSourceReaderFromMediaSource,
    MFCreateVideoSampleAllocatorEx, MFEnumDeviceSources, MFStartup, MFSTARTUP_FULL,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, IClassFactory, COINIT_MULTITHREADED};
use windows::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE, SEC_RESERVE};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const LONG_ENOUGH: Duration = Duration::from_secs(20);

/// The memory's name is the user's, so one test at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where Windows writes the process id of the program that opened the camera:
/// MF_FRAMESERVER_CLIENTCONTEXT_CLIENTPID.
const PROGRAM: GUID = GUID::from_u128(0x5f8d322e_0fe4_43e4_9e50_d83ecd9fc2b8);

/// A program that shows the camera.
struct Program {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    /// Only for a camera that isn't in Windows' camera service.
    allocator: Option<IMFVideoSampleAllocatorEx>,
}

// SAFETY: Media Foundation's objects may be used from any thread.
unsafe impl Send for Program {}
unsafe impl Sync for Program {}

impl Program {
    fn new(user: &str) -> Self {
        Self::of(std::process::id(), user)
    }

    /// With the camera of `user`, opened by this process.
    fn of(program: u32, user: &str) -> Self {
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
            activate.SetUINT32(&PROGRAM, program).unwrap();
            let source: IMFMediaSource = activate.ActivateObject().unwrap();
            let mut allocator = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut allocator)
                .unwrap();
            let allocator = IMFVideoSampleAllocatorEx::from_raw(allocator.cast());
            give_allocator(&source, &allocator);
            Self::with(source, Some(allocator))
        }
    }

    fn with(source: IMFMediaSource, allocator: Option<IMFVideoSampleAllocatorEx>) -> Self {
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, None) }.unwrap();
        Self {
            source,
            reader,
            allocator,
        }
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
            Some(Self::with(named.ActivateObject().unwrap(), None))
        }
    }

    /// Also while it runs, as programs do.
    fn choose(&self, size: usize) {
        unsafe {
            let kind = self.reader.GetNativeMediaType(VIDEO, size as u32).unwrap();
            self.reader.SetCurrentMediaType(VIDEO, None, &kind).unwrap();
        }
    }

    /// The next sample, or none when only something about them changed.
    fn sample(&self) -> Result<Option<IMFSample>> {
        let (mut flags, mut sample) = (0, None);
        unsafe {
            self.reader
                .ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))?;
        }
        Ok(sample)
    }

    /// The next picture, without padding.
    fn picture(&self) -> Vec<u8> {
        let until = Instant::now() + LONG_ENOUGH;
        while Instant::now() < until {
            unsafe {
                let Some(sample) = self.sample().unwrap() else {
                    continue;
                };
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

fn give_allocator(source: &IMFMediaSource, allocator: &IMFVideoSampleAllocatorEx) {
    let control: IMFSampleAllocatorControl = source.cast().unwrap();
    unsafe { control.SetDefaultAllocator(0, allocator).unwrap() };
}

impl Drop for Program {
    fn drop(&mut self) {
        // A test may have ended it already.
        let _ = unsafe { self.source.Shutdown() };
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
            camera.wanted();
            camera.show(2, &mut |to| to.fill(light));
            bytes.iter().all(|b| *b == light)
        });
        drop(camera);
        program.sees("the still picture", |bytes| bytes == still);
    }
}

/// Another user's program gets the still picture, and asks nobody anything.
#[test]
fn only_this_users_programs_see_the_pictures() {
    let _alone = alone();
    let mut camera = PcCamera::without_windows_camera().unwrap();
    // Process 4 is Windows itself.
    let theirs = Program::of(4, &PcCamera::user());
    theirs.choose(1);
    let still = still::picture(SIZES[1]);
    for _ in 0..30 {
        assert!(theirs.picture() == still);
        assert_eq!(camera.wanted(), None);
        camera.show(1, &mut |to| to.fill(90));
    }
    drop(theirs);
    let ours = Program::new(&PcCamera::user());
    ours.choose(1);
    ours.sees("the app's picture", |bytes| {
        camera.wanted();
        camera.show(1, &mut |to| to.fill(90));
        bytes.iter().all(|b| *b == 90)
    });
}

/// A program may keep the pictures it got. The camera then waits for a free
/// place, and answers and ends all the same.
#[test]
fn the_camera_answers_when_a_program_keeps_its_pictures() {
    let program = Arc::new(Program::new("nobody"));
    program.choose(2);
    let kept = Arc::new(AtomicUsize::new(0));
    let (reads, count) = (program.clone(), kept.clone());
    // It waits for the next picture for ever.
    std::thread::spawn(move || {
        let mut samples = Vec::new();
        while let Ok(sample) = reads.sample() {
            samples.extend(sample);
            count.store(samples.len(), Ordering::Relaxed);
        }
    });
    let (mut last, mut since) = (0, Instant::now());
    while last < 5 || since.elapsed() < Duration::from_millis(500) {
        let now = kept.load(Ordering::Relaxed);
        if now != last {
            (last, since) = (now, Instant::now());
        }
        assert!(since.elapsed() < LONG_ENOUGH, "only {last} pictures came");
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..20 {
        let start = Instant::now();
        // As good as any other call: they all need the same lock.
        give_allocator(&program.source, program.allocator.as_ref().unwrap());
        let took = start.elapsed();
        assert!(took < Duration::from_millis(300), "{last} kept, {took:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let start = Instant::now();
    unsafe { program.source.Shutdown().unwrap() };
    assert!(start.elapsed() < Duration::from_secs(3));
}

/// Memory of the same name that isn't the app's own isn't used.
#[test]
fn memory_of_others_is_left_alone() {
    let _alone = alone();
    let user = PcCamera::user();
    let name = HSTRING::from(format!("Local\\{}", section_names(&user)[0]));
    let bytes = feed_bytes() as u32;
    // Everybody may read this one, as nobody said otherwise.
    let theirs = unsafe {
        CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, bytes, &name).unwrap()
    };
    assert!(PcCamera::without_windows_camera().is_err());
    unsafe { CloseHandle(theirs).unwrap() };

    // The app's own may still be there from its last run.
    let first = PcCamera::without_windows_camera().unwrap();
    let mut second = PcCamera::without_windows_camera().unwrap();
    drop(first);
    let program = Program::new(&user);
    program.choose(2);
    program.sees("the app's picture", |bytes| {
        second.wanted();
        second.show(2, &mut |to| to.fill(90));
        bytes.iter().all(|b| *b == 90)
    });
    drop((program, second));

    // Only promised memory, or a file's: reading it could fail at any time.
    let still = still::picture(SIZES[2]);
    let path = std::env::temp_dir().join(format!("em-camera-{}", std::process::id()));
    let file = File::create_new(&path).unwrap();
    file.set_len(bytes.into()).unwrap();
    let file = HANDLE(file.as_raw_handle());
    for (file, kind) in [
        (INVALID_HANDLE_VALUE, PAGE_READWRITE | SEC_RESERVE),
        (file, PAGE_READWRITE),
    ] {
        unsafe {
            let memory = CreateFileMappingW(file, None, kind, 0, bytes, &name).unwrap();
            let program = Program::new(&user);
            program.choose(2);
            for _ in 0..3 {
                assert!(program.picture() == still);
            }
            drop(program);
            CloseHandle(memory).unwrap();
        }
    }
    std::fs::remove_file(path).unwrap();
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
            camera.wanted();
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
        camera.wanted();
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
