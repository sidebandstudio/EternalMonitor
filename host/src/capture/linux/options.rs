use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

impl FromStr for Size {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let invalid = "Use an even size from 320x240 to 7680x4320".to_owned();
        let Some((w, h)) = s.split_once('x') else {
            return Err(invalid);
        };
        let (Ok(width), Ok(height)) = (w.parse::<u16>(), h.parse::<u16>()) else {
            return Err(invalid);
        };
        if !(320..=7680).contains(&width)
            || !(240..=4320).contains(&height)
            || width % 2 != 0
            || height % 2 != 0
        {
            return Err(invalid);
        }
        Ok(Size { width, height })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub extend: Option<Size>,
    pub output: Option<String>,
    pub tablet: bool,
    pub input: bool,
    pub pen: bool,
    pub ease_crossing: bool,
    pub sound: bool,
    pub hevc: bool,
    pub deck: bool,
    pub camera: bool,
    pub fps: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            extend: None,
            output: None,
            tablet: false,
            input: false,
            pen: false,
            ease_crossing: false,
            sound: false,
            hevc: false,
            deck: false,
            camera: false,
            fps: 60,
        }
    }
}

pub const HELP: &str =
    "eternal-host [--gui]     Open EternalMonitor\neternal-host --mirror | --extend | --tablet
  --size WIDTHxHEIGHT  Second display size (default 1920x1080)
  --output NAME        One X11 monitor instead of the full desktop
  --fps 30|60|90|120   Capture rate
  --input              Allow touch, mouse and keyboard
  --ease-crossing      Cross unequal screen edges in Second Screen (requires --input)
  --pen                Enable pressure and tilt via /dev/uinput
  --hevc               Prefer H.265 when both ends support it
  --sound              Share the audio output
  --deck               Enable Deck actions
  --camera             Provide an iOS camera through PipeWire
Press Ctrl+C to stop. On X11 --mirror includes all monitors by default.";

impl Options {
    pub fn target(&self) -> crate::control::CaptureTarget {
        use crate::control::CaptureTarget;
        if self.extend.is_some() {
            CaptureTarget::VirtualExtended
        } else if let Some(output) = &self.output {
            CaptureTarget::Output(output.clone())
        } else {
            CaptureTarget::PrimaryAuto
        }
    }

    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut o = Self::default();
        match args.next().as_deref() {
            Some("--mirror") => (),
            Some("--extend") => {
                o.extend = Some(Size {
                    width: 1920,
                    height: 1080,
                })
            }
            Some("--tablet") => {
                o.tablet = true;
                o.pen = true;
            }
            _ => return Err(HELP.into()),
        }
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--size" if o.extend.is_some() => {
                    o.extend = Some(args.next().ok_or("Missing size")?.parse()?)
                }
                "--output" if o.extend.is_none() && !o.tablet => {
                    o.output = Some(args.next().ok_or("Missing output")?)
                }
                "--fps" => {
                    o.fps = args
                        .next()
                        .and_then(|s| s.parse().ok())
                        .filter(|v| matches!(v, 30 | 60 | 90 | 120))
                        .ok_or("Use 30, 60, 90 or 120 fps")?;
                }
                "--input" if !o.tablet => o.input = true,
                "--hevc" if !o.tablet => o.hevc = true,
                "--pen" => o.pen = true,
                "--ease-crossing" if o.extend.is_some() => o.ease_crossing = true,
                "--sound" if !o.tablet => o.sound = true,
                "--camera" => o.camera = true,
                "--deck" => o.deck = true,
                _ => return Err(format!("Unknown or incompatible option {arg}\n{HELP}")),
            }
        }
        if o.ease_crossing && !o.input {
            return Err("Use --input with --ease-crossing".into());
        }
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modes_are_exclusive_and_never_grant_input_implicitly() {
        let parse = |s: &str| Options::parse(s.split_whitespace().map(str::to_string));
        for s in [
            "--extend --mirror",
            "--mirror --size 640x480",
            "--extend --output DP-1",
            "--extend --size 321x240",
            "--tablet --sound",
            "--tablet --input",
            "--tablet --output DUMMY0",
            "--mirror --fps 500",
        ] {
            assert!(parse(s).is_err(), "{s}")
        }
        let o = parse("--extend --size 960x540").unwrap();
        assert_eq!(o.extend.unwrap().width, 960);
        assert!(!o.input && !o.pen && !o.camera && !o.deck && !o.sound);
    }
}
