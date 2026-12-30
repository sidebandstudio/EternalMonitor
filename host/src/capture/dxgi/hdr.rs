//! Capture HDR mirrors before the 8-bit Desktop Duplication conversion clips
//! the whites. The rest of the pipeline, including the cursor, stays SDR BGRA.
use std::time::{Duration, Instant};
use windows::core::{s, Interface, Result, PCSTR};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_SDR_WHITE_LEVEL, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::{IDXGIOutput1, IDXGIOutput6, IDXGIOutputDuplication};

pub(super) type Capture = (IDXGIOutputDuplication, Option<Mapper>);

pub(super) fn open(output: &IDXGIOutput1, device: &ID3D11Device, try_hdr: bool) -> Result<Capture> {
    if try_hdr {
        if let Some((out, white)) = hdr_display(output) {
            let formats = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
            let attempt = Mapper::new(device, white).and_then(|mapper| {
                let duplication = unsafe { out.DuplicateOutput1(device, 0, &formats) }?;
                Ok((duplication, mapper))
            });
            match attempt {
                Ok((duplication, mapper)) => {
                    tracing::info!(
                        white = mapper.white.SDRWhiteLevel,
                        "HDR mirror: native desktop duplication"
                    );
                    return Ok((duplication, Some(mapper)));
                }
                Err(error) if super::device_lost(&error) => return Err(error),
                Err(error) => {
                    tracing::warn!(%error, "HDR capture unavailable; using standard duplication")
                }
            }
        }
    }
    unsafe { output.DuplicateOutput(device) }.map(|dup| (dup, None))
}

fn hdr_display(output: &IDXGIOutput1) -> Option<(IDXGIOutput6, DISPLAYCONFIG_SDR_WHITE_LEVEL)> {
    let output = output.cast::<IDXGIOutput6>().ok()?;
    let desc = unsafe { output.GetDesc1() }.ok()?;
    if desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
        return None;
    }
    let name = super::utf16_to_string(&desc.DeviceName);
    let (paths, _) = crate::vdd_snapshot::display_config(QDC_ONLY_ACTIVE_PATHS)?;
    for path in paths {
        if !crate::gpu_preference::source_name(&path)
            .is_some_and(|source| source.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut white.header) } == 0 && white.SDRWhiteLevel > 0
        {
            return Some((output, white));
        }
    }
    None
}

fn compile(entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>> {
    let source = include_bytes!("hdr.hlsl");
    let mut code = None;
    // SAFETY: input is the bundled shader, and the blob owns its bytes until copied.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            profile,
            0,
            0,
            &mut code,
            None,
        )?;
        let code = code.unwrap();
        Ok(
            std::slice::from_raw_parts(code.GetBufferPointer().cast(), code.GetBufferSize())
                .to_vec(),
        )
    }
}

struct Surfaces {
    size: (u32, u32),
    input: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    output: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
}

impl Surfaces {
    fn new(device: &ID3D11Device, size: (u32, u32)) -> Result<Self> {
        let texture = |format, bind: D3D11_BIND_FLAG| {
            let desc = D3D11_TEXTURE2D_DESC {
                Format: format,
                Usage: D3D11_USAGE_DEFAULT,
                CPUAccessFlags: 0,
                BindFlags: bind.0 as u32,
                ..super::make_staging_desc(size.0, size.1)
            };
            let mut texture = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }?;
            Ok::<_, windows::core::Error>(texture.unwrap())
        };
        // The acquired surface need not have shader-resource binding enabled.
        let input = texture(DXGI_FORMAT_R16G16B16A16_FLOAT, D3D11_BIND_SHADER_RESOURCE)?;
        let output = texture(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, D3D11_BIND_RENDER_TARGET)?;
        let (mut view, mut target) = (None, None);
        unsafe {
            device.CreateShaderResourceView(&input, None, Some(&mut view))?;
            device.CreateRenderTargetView(&output, None, Some(&mut target))?;
        }
        Ok(Self {
            size,
            input,
            view: view.unwrap(),
            output,
            target: target.unwrap(),
        })
    }
}

/// Only the extra FP16 conversion resources are optional. In particular,
/// ReleaseFrame and CPU readback failures must keep their normal handling.
#[derive(Debug)]
pub(super) enum ReadError {
    Frame(windows::core::Error),
    Surfaces(windows::core::Error),
}

impl From<windows::core::Error> for ReadError {
    fn from(error: windows::core::Error) -> Self {
        Self::Frame(error)
    }
}

pub(super) struct Mapper {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    constants: ID3D11Buffer,
    white: DISPLAYCONFIG_SDR_WHITE_LEVEL,
    last_check: Instant,
    surfaces: Option<Surfaces>,
}

impl Mapper {
    fn new(device: &ID3D11Device, white: DISPLAYCONFIG_SDR_WHITE_LEVEL) -> Result<Self> {
        let (mut vs, mut ps, mut constants) = (None, None, None);
        unsafe {
            device.CreateVertexShader(
                &compile(s!("fullscreen"), s!("vs_4_0"))?,
                None,
                Some(&mut vs),
            )?;
            device.CreatePixelShader(
                &compile(s!("tonemap"), s!("ps_4_0"))?,
                None,
                Some(&mut ps),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
        }
        Ok(Self {
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            constants: constants.unwrap(),
            white,
            last_check: Instant::now(),
            surfaces: None,
        })
    }

    fn ensure_surfaces(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
    ) -> std::result::Result<(), ReadError> {
        if self.surfaces.as_ref().is_none_or(|s| s.size != size) {
            self.surfaces = Some(Surfaces::new(device, size).map_err(ReadError::Surfaces)?);
        }
        Ok(())
    }

    fn convert(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src: &ID3D11Texture2D,
        size: (u32, u32),
        dst: &ID3D11Texture2D,
    ) -> std::result::Result<(), ReadError> {
        let mut update = self.surfaces.is_none();
        if self.last_check.elapsed() >= Duration::from_secs(2) {
            self.last_check = Instant::now();
            let mut white = self.white;
            if unsafe { DisplayConfigGetDeviceInfo(&mut white.header) } == 0
                && white.SDRWhiteLevel > 0
                && white.SDRWhiteLevel != self.white.SDRWhiteLevel
            {
                self.white = white;
                update = true;
            }
        }
        self.ensure_surfaces(device, size)?;
        let surface = self.surfaces.as_ref().unwrap();
        // SAFETY: the capture loop exclusively owns this immediate context.
        // Both copies have matching dimensions and compatible DXGI format groups.
        unsafe {
            if update {
                let constants = [1000.0f32 / self.white.SDRWhiteLevel as f32, 0.0, 0.0, 0.0];
                ctx.UpdateSubresource(&self.constants, 0, None, constants.as_ptr().cast(), 0, 0);
            }
            ctx.CopyResource(&surface.input, src);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: size.0 as f32,
                Height: size.1 as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(surface.view.clone())]));
            ctx.OMSetRenderTargets(Some(&[Some(surface.target.clone())]), None);
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            ctx.CopyResource(dst, &surface.output);
        }
        Ok(())
    }
}

pub(super) fn stage(
    mapper: &mut Option<Mapper>,
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    src: &ID3D11Texture2D,
    dst: &ID3D11Texture2D,
) -> std::result::Result<u32, ReadError> {
    if let Some(mapper) = mapper {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            mapper.convert(device, ctx, src, (desc.Width, desc.Height), dst)?;
            return Ok((mapper.white.SDRWhiteLevel * 80 + 500) / 1000);
        }
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(ReadError::Frame(
                windows::Win32::Foundation::E_UNEXPECTED.into(),
            ));
        }
    }
    unsafe { ctx.CopyResource(dst, src) };
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

    use super::super::{copy_staging, create_staging, stage_and_release, Rotation};

    // Use software D3D and the real shader, staging texture and readback.
    fn warp_device() -> Result<ID3D11Device> {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        Ok(device.unwrap())
    }

    #[test]
    fn deferred_surface_failure_is_optional_on_first_frame_and_resize() -> Result<()> {
        let device = warp_device()?;
        let mut mapper = Mapper::new(&device, DISPLAYCONFIG_SDR_WHITE_LEVEL::default())?;
        // A zero width makes WARP reject the real allocation deterministically
        // without exhausting GPU memory. Try both an empty and a populated cache.
        for cached in [false, true] {
            if cached {
                mapper.ensure_surfaces(&device, (4, 1)).unwrap();
            }
            assert!(matches!(
                mapper.ensure_surfaces(&device, (0, 1)),
                Err(ReadError::Surfaces(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn the_shared_resize_texture_must_succeed_even_in_standard_capture() -> Result<()> {
        let device = warp_device()?;
        let mut releases = 0;
        let result = stage_and_release(
            || {
                create_staging(&device, 0, 1)?;
                Ok(Some(0))
            },
            || {
                releases += 1;
                Ok(())
            },
        );
        assert_eq!(releases, 1);
        assert!(matches!(result, Err(ReadError::Frame(_))));
        Ok(())
    }

    #[test]
    fn readback_errors_are_not_surface_failures() {
        let error =
            windows::core::Error::from(windows::Win32::Graphics::Dxgi::DXGI_ERROR_ACCESS_LOST);
        assert!(matches!(ReadError::from(error), ReadError::Frame(_)));
    }

    fn mapping(device: &ID3D11Device, level: u32) -> Result<Mapper> {
        Mapper::new(
            device,
            DISPLAYCONFIG_SDR_WHITE_LEVEL {
                SDRWhiteLevel: level,
                ..Default::default()
            },
        )
    }

    fn render_row(format: DXGI_FORMAT, bytes: &[u8], level: Option<u32>) -> Result<Vec<[u8; 4]>> {
        let device = warp_device()?;
        let mut mapper = level.map(|v| mapping(&device, v)).transpose()?;
        render(&device, &mut mapper, format, bytes, 1, Rotation::Identity)
    }

    fn render(
        device: &ID3D11Device,
        mapper: &mut Option<Mapper>,
        format: DXGI_FORMAT,
        bytes: &[u8],
        height: u32,
        rotation: Rotation,
    ) -> Result<Vec<[u8; 4]>> {
        let ctx = unsafe { device.GetImmediateContext()? };
        let stride = if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            8
        } else {
            4
        };
        let width = (bytes.len() / stride) as u32 / height;
        let pitch = width * stride as u32;
        assert_eq!(bytes.len(), (pitch * height) as usize);
        let mut src = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            ArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            ..Default::default()
        };
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut src))?;
        }
        let src = src.unwrap();
        let dst = create_staging(device, width, height)?;
        // SAFETY: the input has exactly height rows at this pitch.
        unsafe { ctx.UpdateSubresource(&src, 0, None, bytes.as_ptr().cast(), pitch, 0) };
        let white = stage(mapper, device, &ctx, &src, &dst).expect("stage test frame");
        if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            let level = mapper.as_ref().unwrap().white.SDRWhiteLevel;
            assert_eq!(white, (level * 80 + 500) / 1000);
        } else {
            assert_eq!(white, 0);
        }
        let size = (width, height);
        let row = rotation.upright(size).0 as usize * 4;
        let mut pixels = vec![[0; 4]; (width * height) as usize];
        copy_staging(&ctx, &dst, size, rotation, row, pixels.as_flattened_mut())?;
        Ok(pixels)
    }

    #[test]
    fn one_mapper_survives_resize_rotation_and_a_temporary_bgra_frame() -> Result<()> {
        let device = warp_device()?;
        let mut mapper = Some(mapping(&device, 1000)?);
        // Six different colors make a transposition or a stale row visible.
        let rgba = [
            [0x3c00u16, 0, 0, 0],
            [0, 0x3c00, 0, 0],
            [0, 0, 0x3c00, 0],
            [0x3800, 0x3800, 0x3800, 0],
            [0, 0, 0, 0],
            [0x3c00, 0x3c00, 0x3c00, 0],
        ];
        let bytes: Vec<_> = rgba
            .into_iter()
            .flatten()
            .flat_map(u16::to_le_bytes)
            .collect();
        let hdr = DXGI_FORMAT_R16G16B16A16_FLOAT;
        let first = render(&device, &mut mapper, hdr, &bytes, 2, Rotation::Identity)?;
        assert!(first[0][2] > 245 && first[1][1] > 245 && first[2][0] > 245);
        assert!(first[3][0].abs_diff(188) <= 1 && first[4][0] == 0 && first[5][0] > 245);
        let bgra = [[23u8, 52, 90, 255], [14, 8, 78, 255]];
        assert_eq!(
            render(
                &device,
                &mut mapper,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                bgra.as_flattened(),
                1,
                Rotation::Identity
            )?,
            bgra
        );
        for (height, rotation, order) in [
            (2, Rotation::Rotate90, [3, 0, 4, 1, 5, 2]),
            (3, Rotation::Rotate270, [1, 3, 5, 0, 2, 4]),
            (1, Rotation::Rotate180, [5, 4, 3, 2, 1, 0]),
            (2, Rotation::Identity, [0, 1, 2, 3, 4, 5]),
        ] {
            let pixels = render(&device, &mut mapper, hdr, &bytes, height, rotation)?;
            assert_eq!(
                pixels,
                order.map(|i| first[i]),
                "{height} rows, {rotation:?}"
            );
        }
        Ok(())
    }

    /// Offscreen driver check. Set ETERNAL_HDR_ADAPTER to the DXGI adapter
    /// index to exercise a second GPU on a hybrid laptop. No screen is read.
    #[test]
    #[ignore = "native: needs a hardware D3D11 adapter and memory for 4K textures"]
    fn hardware_hdr_readback_at_desktop_sizes() -> Result<()> {
        use super::super::{create_device, utf16_to_string, CreateDXGIFactory1, IDXGIFactory1};
        use windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE;
        let index = std::env::var("ETERNAL_HDR_ADAPTER")
            .map(|s| s.parse::<u32>().expect("DXGI adapter index"))
            .unwrap_or(0);
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let adapter = unsafe { factory.EnumAdapters1(index)? };
        let desc = unsafe { adapter.GetDesc1()? };
        assert_eq!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, 0);
        eprintln!("Adapter {index}: {}", utf16_to_string(&desc.Description));
        let device = create_device(adapter, || {}).expect("D3D11 device creation timed out")?;
        let mut mapper = Some(mapping(&device, 1000)?);
        // Black, half-red, half-green and half-blue in linear FP16.
        let half = 0x3800u16;
        let lights = [[0; 4], [half, 0, 0, 0], [0, half, 0, 0], [0, 0, half, 0]]
            .map(|rgba| rgba.map(u16::to_le_bytes));
        let bgra = [
            [0u8, 0, 0, 255],
            [0, 0, 188, 255],
            [0, 188, 0, 255],
            [188, 0, 0, 255],
        ];
        for (w, h, turn) in [
            (1920, 1200, Rotation::Identity),
            (257, 513, Rotation::Rotate90),
            (1365, 767, Rotation::Rotate180),
            (1200, 1920, Rotation::Rotate270),
            (2560, 1440, Rotation::Identity),
            (3840, 2160, Rotation::Identity),
        ] {
            // Odd widths also exercise the driver's row padding.
            let color = |x: usize, y: usize| (x + 3 * y + x / 11 + y / 21) % 4;
            let mut bytes = Vec::with_capacity(w * h * 8);
            for y in 0..h {
                for x in 0..w {
                    bytes.extend_from_slice(lights[color(x, y)].as_flattened());
                }
            }
            let result = render(
                &device,
                &mut mapper,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                &bytes,
                h as u32,
                turn,
            )?;
            for y in 0..h {
                for x in 0..w {
                    let offset = match turn {
                        Rotation::Identity => y * w + x,
                        Rotation::Rotate90 => x * h + (h - y - 1),
                        Rotation::Rotate180 => (h - y - 1) * w + (w - x - 1),
                        Rotation::Rotate270 => (w - x - 1) * h + y,
                    };
                    let expected = bgra[color(x, y)];
                    let actual = result[offset];
                    assert!(
                        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
                        "{w}x{h} {turn:?} ({x},{y}): {actual:?} vs {expected:?}"
                    );
                }
            }
            eprintln!("{w}x{h} {turn:?}, validated {} pixels", result.len());
        }
        Ok(())
    }

    #[test]
    fn bgra_is_copied_even_if_hdr_duplication_returns_an_eight_bit_frame() -> Result<()> {
        let pixels = [
            [1u8, 26, 93, 255],
            [180, 180, 180, 255],
            [255, 255, 255, 255],
        ];
        for level in [None, Some(2250)] {
            let result = render_row(DXGI_FORMAT_B8G8R8A8_UNORM, pixels.as_flattened(), level)?;
            assert_eq!(result, pixels);
        }
        Ok(())
    }

    #[test]
    fn sc_rgb_tracks_desktop_white_and_keeps_channels_in_order() -> Result<()> {
        // The same half-white and white at 80, 160 and 320 nits. FP16 can
        // also represent negative light; the SDR output must clamp it to 0.
        for (level, half, white) in [
            (1000, 0x3800u16, 0x3c00u16),
            (2000, 0x3c00, 0x4000),
            (4000, 0x4000, 0x4400),
        ] {
            let bytes: Vec<_> = [
                [half, half, half, 0],
                [white, white, white, 0x3c00],
                [0xbc00, half, 0, 0],
                [0, 0, white, 0x3c00],
            ]
            .into_iter()
            .flatten()
            .flat_map(u16::to_le_bytes)
            .collect();
            let pixels = render_row(DXGI_FORMAT_R16G16B16A16_FLOAT, &bytes, Some(level))?;
            let gray = pixels[0][0];
            let brightest = pixels[1][0];
            assert!(gray.abs_diff(188) <= 1, "{pixels:?}");
            assert!(brightest.abs_diff(253) <= 1, "{pixels:?}");
            assert_eq!(pixels[0], [gray, gray, gray, 255]);
            assert_eq!(pixels[1], [brightest, brightest, brightest, 255]);
            assert_eq!(pixels[2], [0, gray, 0, 255]);
            assert_eq!(pixels[3], [brightest, 0, 0, 255]);
        }
        Ok(())
    }

    #[test]
    fn hdr_keeps_light_dividers_visible_and_reserves_highlight_headroom() -> Result<()> {
        // Two one-pixel dividers (sRGB 245 and 250) on a 180-nit white
        // background, followed by 1.125x and 2x reference white in scRGB.
        let row = [0x4080u16, 0x401c, 0x4080, 0x404d, 0x4080, 0x4110, 0x4480];
        let bytes: Vec<_> = row
            .into_iter()
            .flat_map(|v| [v, v, v, 0x3c00])
            .flat_map(u16::to_le_bytes)
            .collect();
        let result = render_row(DXGI_FORMAT_R16G16B16A16_FLOAT, &bytes, Some(2250))?;
        let white = result[0][0];
        assert_eq!(result[0], result[2]);
        assert_eq!(result[0], result[4]);
        for (divider, gray, min_gap) in [(result[1], 245, 8), (result[3], 250, 3)] {
            assert!(divider[..3].iter().all(|c| c.abs_diff(gray) <= 1));
            assert!(white.saturating_sub(divider[0]) >= min_gap, "{result:?}");
        }
        assert!(
            white < result[5][0] && result[5][0] < result[6][0],
            "{result:?}"
        );
        Ok(())
    }

    #[test]
    fn hdr_white_and_near_white_stay_distinct() -> Result<()> {
        // Linear half-floats for sRGB gray at Windows' 180-nit desktop white,
        // then a 360-nit highlight and a saturated red pixel.
        let mut rgba = [
            0, 0x2f62, 0x37c5, 0x3a54, 0x3c1c, 0x3d33, 0x3e71, 0x3f7a, 0x401c, 0x404d, 0x4080,
            0x4480, 0x4080,
        ]
        .map(|v: u16| [v, v, v, 0x3c00]);
        rgba[12] = [0x4080, 0, 0, 0x3c00];
        let bytes: Vec<_> = rgba
            .into_iter()
            .flatten()
            .flat_map(u16::to_le_bytes)
            .collect();
        let pixels = render_row(DXGI_FORMAT_R16G16B16A16_FLOAT, &bytes, Some(2250))?;
        for (pixel, gray) in pixels
            .iter()
            .zip([0, 64, 128, 160, 180, 200, 220, 235, 245])
        {
            assert!(
                pixel[..3].iter().all(|c| c.abs_diff(gray) <= 1),
                "{pixels:?}"
            );
        }
        assert!(
            pixels[..12].windows(2).all(|w| w[0][0] < w[1][0]),
            "{pixels:?}"
        );
        assert_eq!(pixels[12], [0, 0, pixels[10][0], 255]);
        Ok(())
    }
}
