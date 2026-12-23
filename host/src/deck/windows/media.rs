use std::sync::Arc;
use std::time::{Duration, Instant};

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

use crate::deck::music::{Order, Player, Playing};
use crate::deck::png;
use crate::deck::source::Picture;

/// A cover's width and height on a button.
const COVER: u32 = 160;
/// Programs name the next title first and bring its cover a moment later.
const COVER_SETTLES: Duration = Duration::from_secs(4);

/// The program Windows shows in its own media controls.
#[derive(Default)]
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
    fn program(&mut self) -> Option<Program> {
        if self.manager.is_none() {
            let asked = Manager::RequestAsync().and_then(|asked| asked.get());
            self.manager = asked.ok();
        }
        self.manager.as_ref()?.GetCurrentSession().ok()
    }
}

fn read(program: &Program) -> windows::core::Result<(Playing, Option<About>)> {
    let status = program.GetPlaybackInfo()?.PlaybackStatus()?;
    // A program may be slow to say what it plays, but it plays.
    let about = program.TryGetMediaPropertiesAsync()?.get().ok();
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
fn cover(about: &About) -> windows::core::Result<Option<Vec<u8>>> {
    let stream = about.Thumbnail()?.OpenReadAsync()?.get()?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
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
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Straight,
            &small,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .get()?
        .DetachPixelData()?;
    Ok(png(COVER, COVER, &pixels))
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
            now.picture = cover(about).ok().flatten().map(Picture::new);
        }
        self.cover.insert(now).picture.clone()
    }
}

impl Player for Session {
    fn playing(&mut self) -> Option<Playing> {
        let (mut playing, about) = read(&self.program()?).ok()?;
        playing.cover = about.and_then(|about| self.cover_of(&playing, &about));
        Some(playing)
    }

    fn order(&mut self, order: Order) -> bool {
        let Some(program) = self.program() else {
            // The key wakes the program that played last.
            return super::media_key(order);
        };
        let asked = match order {
            Order::PlayOrPause => program.TryTogglePlayPauseAsync(),
            Order::Next => program.TrySkipNextAsync(),
            Order::Back => program.TrySkipPreviousAsync(),
        };
        asked.and_then(|asked| asked.get()).unwrap_or(false)
    }
}
