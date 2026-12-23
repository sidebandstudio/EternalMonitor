use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use windows::core::RuntimeType;
use windows::Foundation::{AsyncOperationCompletedHandler, IAsyncOperation};
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapBounds, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
    BitmapTransform, ColorManagementMode, ExifOrientationMode,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Program,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as About,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use crate::deck::music::{Order, Player, Playing};
use crate::deck::png;
use crate::deck::source::Picture;

/// A cover's width and height on a button.
const COVER: u32 = 160;
/// Programs name the next title first and bring its cover a moment later.
const COVER_SETTLES: Duration = Duration::from_secs(4);

/// A program that plays answers for itself, and may never do so.
const ANSWERS: Duration = Duration::from_secs(1);

/// What `asked` brings, unless that takes too long.
fn answer<T: RuntimeType + 'static>(
    asked: windows::core::Result<IAsyncOperation<T>>,
    until: Instant,
) -> Option<T> {
    let asked = asked.ok()?;
    let (tell, told) = mpsc::channel();
    let done = AsyncOperationCompletedHandler::new(move |_, _| {
        let _ = tell.send(());
        Ok(())
    });
    asked.SetCompleted(&done).ok()?;
    let left = until.saturating_duration_since(Instant::now());
    if told.recv_timeout(left).is_err() {
        let _ = asked.Cancel();
        return None;
    }
    asked.GetResults().ok()
}

/// The program Windows shows in its own media controls.
pub(super) struct Session {
    manager: Option<Manager>,
    cover: Option<Cover>,
}

/// The cover of one title, read again until it settles.
struct Cover {
    title: String,
    since: Instant,
    picture: Option<Arc<Picture>>,
}

impl Session {
    /// On the source's thread, which stays in this apartment until it ends.
    pub fn new() -> Self {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            manager: None,
            cover: None,
        }
    }

    fn program(&mut self, until: Instant) -> Option<Program> {
        if self.manager.is_none() {
            self.manager = answer(Manager::RequestAsync(), until);
        }
        self.manager.as_ref()?.GetCurrentSession().ok()
    }
}

fn read(program: &Program, until: Instant) -> windows::core::Result<(Playing, Option<About>)> {
    let status = program.GetPlaybackInfo()?.PlaybackStatus()?;
    // A program may be slow to say what it plays, but it plays.
    let about = answer(program.TryGetMediaPropertiesAsync(), until);
    let text = |read: fn(&About) -> windows::core::Result<windows::core::HSTRING>| {
        let text = about.as_ref().and_then(|about| read(about).ok());
        text.map(|text| text.to_string_lossy()).unwrap_or_default()
    };
    let playing = Playing {
        title: text(About::Title),
        artist: text(About::Artist),
        plays: status == Status::Playing,
        cover: None,
    };
    Ok((playing, about))
}

/// The middle of the cover, small enough for a button.
fn cover(about: &About, until: Instant) -> windows::core::Result<Option<Vec<u8>>> {
    let Some(stream) = answer(about.Thumbnail()?.OpenReadAsync(), until) else {
        return Ok(None);
    };
    let Some(decoder) = answer(BitmapDecoder::CreateAsync(&stream), until) else {
        return Ok(None);
    };
    let (width, height) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    let shorter = width.min(height).max(1);
    let scaled = |side: u32| (side * COVER).div_ceil(shorter);
    let (width, height) = (scaled(width), scaled(height));
    let small = BitmapTransform::new()?;
    small.SetScaledWidth(width)?;
    small.SetScaledHeight(height)?;
    small.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    small.SetBounds(BitmapBounds {
        X: (width - COVER) / 2,
        Y: (height - COVER) / 2,
        Width: COVER,
        Height: COVER,
    })?;
    let pixels = decoder.GetPixelDataTransformedAsync(
        BitmapPixelFormat::Rgba8,
        BitmapAlphaMode::Straight,
        &small,
        ExifOrientationMode::IgnoreExifOrientation,
        ColorManagementMode::DoNotColorManage,
    );
    let Some(pixels) = answer(pixels, until) else {
        return Ok(None);
    };
    Ok(png(COVER, COVER, &pixels.DetachPixelData()?))
}

impl Session {
    fn cover_of(&mut self, playing: &Playing, about: &About) -> Option<Arc<Picture>> {
        let title = format!("{}\n{}", playing.title, playing.artist);
        let known = self.cover.take().filter(|cover| cover.title == title);
        let mut now = known.unwrap_or_else(|| Cover {
            title,
            since: Instant::now(),
            picture: None,
        });
        if now.since.elapsed() < COVER_SETTLES {
            now.picture = cover(about, Instant::now() + ANSWERS)
                .ok()
                .flatten()
                .map(Picture::new);
        }
        self.cover.insert(now).picture.clone()
    }
}

impl Player for Session {
    fn playing(&mut self) -> Option<Playing> {
        let until = Instant::now() + ANSWERS;
        let (mut playing, about) = read(&self.program(until)?, until).ok()?;
        playing.cover = about.and_then(|about| self.cover_of(&playing, &about));
        Some(playing)
    }

    fn order(&mut self, order: Order) -> Option<bool> {
        let until = Instant::now() + ANSWERS;
        let Some(program) = self.program(until) else {
            // The key wakes the program that played last.
            return Some(super::media_key(order));
        };
        let asked = match order {
            Order::PlayOrPause => program.TryTogglePlayPauseAsync(),
            Order::Next => program.TrySkipNextAsync(),
            Order::Back => program.TrySkipPreviousAsync(),
        };
        if asked.is_err() {
            return Some(false);
        }
        answer(asked, until)
    }
}
