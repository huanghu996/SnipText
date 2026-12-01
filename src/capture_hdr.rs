//! HDR is acquired as linear scRGB. Only tone-mapped 8-bit pixels survive the capture.
use std::collections::HashMap;
use std::error::Error;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{factory, IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::{
    Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
    Graphics::Capture::IGraphicsCaptureItemInterop,
    RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED,
};
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, LUID};

type CaptureResult<T> = Result<T, Box<dyn Error>>;

#[derive(Clone, Copy)]
pub(super) enum Profile {
    Sdr,
    Wcg,
    Advanced(Option<f32>),
}

#[derive(Clone, Copy)]
pub(super) struct Mapping {
    white: f32,
    hdr: bool,
}

// Windows SDK DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2 (wingdi.h); windows-sys
// 0.59 only exposes the older query. The v2 query separates HDR from SDR ACM.
#[repr(C)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    encoding: i32,
    bits_per_channel: u32,
    mode: i32,
}

fn header<T>(kind: i32, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    }
}

// Match GDI device names to DisplayConfig targets. Source and target ids need not match.
// A display hot-plug can invalidate the buffer count between the two system calls.
pub(super) fn display_profiles() -> HashMap<String, Profile> {
    let mut profiles = HashMap::new();
    unsafe {
        for _ in 0..3 {
            let (mut np, mut nm) = (0, 0);
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
                break;
            }
            let mut paths = vec![zeroed::<DISPLAYCONFIG_PATH_INFO>(); np as usize];
            let mut modes = vec![zeroed::<DISPLAYCONFIG_MODE_INFO>(); nm as usize];
            let status = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                null_mut(),
            );
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if status != 0 {
                break;
            }
            for path in &paths[..np as usize] {
                let src = path.sourceInfo;
                let target = path.targetInfo;
                let mut name: DISPLAYCONFIG_SOURCE_DEVICE_NAME = zeroed();
                name.header = header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    src.adapterId,
                    src.id,
                );
                if DisplayConfigGetDeviceInfo(&mut name.header) != 0 {
                    continue;
                }
                let chars = &name.viewGdiDeviceName;
                let end = chars.iter().position(|&ch| ch == 0).unwrap_or(chars.len());
                let key = String::from_utf16_lossy(&chars[..end]).to_ascii_uppercase();
                let mut modern: AdvancedColorInfo2 = zeroed();
                modern.header = header::<AdvancedColorInfo2>(15, target.adapterId, target.id);
                if DisplayConfigGetDeviceInfo(&mut modern.header) == 0 {
                    match modern.mode {
                        0 => {
                            profiles.entry(key).or_insert(Profile::Sdr);
                            continue;
                        }
                        1 => {
                            profiles.entry(key).or_insert(Profile::Wcg);
                            continue;
                        }
                        2 => {}
                        _ => continue,
                    }
                } else {
                    let mut color: DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO = zeroed();
                    color.header = header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
                        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                        target.adapterId,
                        target.id,
                    );
                    if DisplayConfigGetDeviceInfo(&mut color.header) != 0 {
                        continue;
                    }
                    // Bit 1 is advancedColorEnabled in the SDK bit field.
                    if color.Anonymous.value & 2 == 0 {
                        profiles.entry(key).or_insert(Profile::Sdr);
                        continue;
                    }
                }
                let mut white: DISPLAYCONFIG_SDR_WHITE_LEVEL = zeroed();
                white.header = header::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    target.adapterId,
                    target.id,
                );
                let level = (DisplayConfigGetDeviceInfo(&mut white.header) == 0
                    && white.SDRWhiteLevel > 0)
                    .then_some(white.SDRWhiteLevel as f32 / 1000.0);
                profiles.insert(key, Profile::Advanced(level));
            }
            break;
        }
    }
    profiles
}

fn display_output(handle: usize) -> CaptureResult<(IDXGIAdapter1, IDXGIOutput)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(err) => return Err(err.into()),
            };
            for out in 0.. {
                let output = match adapter.EnumOutputs(out) {
                    Ok(output) => output,
                    Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(err) => return Err(err.into()),
                };
                if output.GetDesc()?.Monitor.0 as usize == handle {
                    return Ok((adapter, output));
                }
            }
        }
        Err("找不到显示器对应的 DXGI 输出，请检查连接或重新截图".into())
    }
}

pub(super) fn mapping(
    profiles: &HashMap<String, Profile>,
    name: &str,
    handle: usize,
) -> Result<Option<Mapping>, String> {
    let profile = profiles.get(&name.to_ascii_uppercase()).copied();
    match profile {
        Some(Profile::Sdr) => Ok(None),
        Some(Profile::Wcg) => Ok(Some(Mapping {
            white: 1.0,
            hdr: false,
        })),
        Some(Profile::Advanced(Some(level))) => Ok(Some(Mapping {
            white: level,
            hdr: true,
        })),
        Some(Profile::Advanced(None)) => Err(format!(
            "无法读取 {name} 的 HDR 参考白亮度，请检查显示设置后重试"
        )),
        None => {
            // Some drivers do not expose DisplayConfig advanced-color data. A
            // confirmed DXGI SDR output can still use the ordinary screenshot path.
            let color = (|| -> CaptureResult<_> {
                let (_, output) = display_output(handle)?;
                Ok(unsafe { output.cast::<IDXGIOutput6>()?.GetDesc1()? }.ColorSpace)
            })()
            .map_err(|e| format!("无法确认显示器 {name} 的颜色模式：{e}"))?;
            if color == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 {
                Ok(None)
            } else {
                Err(format!(
                    "显示器 {name} 缺少高级颜色参考白亮度（DXGI 模式 {}）",
                    color.0
                ))
            }
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

struct CaptureObjects {
    pool: Direct3D11CaptureFramePool,
    token: Option<i64>,
    session: Option<GraphicsCaptureSession>,
}

impl Drop for CaptureObjects {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            let _ = session.Close();
        }
        if let Some(token) = self.token {
            let _ = self.pool.RemoveFrameArrived(token);
        }
        let _ = self.pool.Close();
    }
}

pub(super) fn capture(
    handle: usize,
    width: u32,
    height: u32,
    mapping: Mapping,
) -> Result<Vec<u8>, String> {
    std::thread::Builder::new()
        .name("HDR capture".into())
        .spawn(move || {
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|e| e.to_string())?;
            let _apartment = Apartment;
            one_frame(handle, width, height, mapping).map_err(|e| e.to_string())
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "HDR 捕获线程意外退出".to_string())?
}

fn one_frame(handle: usize, width: u32, height: u32, mapping: Mapping) -> CaptureResult<Vec<u8>> {
    if !GraphicsCaptureSession::IsSupported()? {
        return Err("Windows Graphics Capture 不可用".into());
    }
    let (adapter, _) = display_output(handle)?;
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            &adapter.cast::<IDXGIAdapter>()?,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    let device = device.ok_or("无法创建设备")?;
    let dxgi: IDXGIDevice = device.cast()?;
    let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(HMONITOR(handle as _))? };
    let size = item.Size()?;
    if (size.Width as u32, size.Height as u32) != (width, height) {
        return Err("显示器尺寸已改变，请重新截图".into());
    }
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt,
        DirectXPixelFormat::R16G16B16A16Float,
        1,
        size,
    )?;
    let mut capture = CaptureObjects {
        pool,
        token: None,
        session: None,
    };
    let (signal, receive) = mpsc::sync_channel(1);
    capture.token = Some(capture.pool.FrameArrived(&TypedEventHandler::<
        Direct3D11CaptureFramePool,
        IInspectable,
    >::new(move |_, _| {
        let _ = signal.try_send(());
        Ok(())
    }))?);
    let session = capture.pool.CreateCaptureSession(&item)?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);
    capture.session = Some(session.clone());
    session.StartCapture()?;
    receive
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "等待 HDR 首帧超时（3 秒）")?;
    let frame = capture.pool.TryGetNextFrame()?;
    let result = read_frame(&device, &frame, width, height, mapping);
    let _ = frame.Close();
    result
}

fn read_frame(
    device: &ID3D11Device,
    frame: &Direct3D11CaptureFrame,
    width: u32,
    height: u32,
    mapping: Mapping,
) -> CaptureResult<Vec<u8>> {
    let actual = frame.ContentSize()?;
    if (actual.Width as u32, actual.Height as u32) != (width, height) {
        return Err("捕获期间屏幕分辨率已变化".into());
    }
    let surface = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?;
    unsafe {
        let source: ID3D11Texture2D = surface.GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        source.GetDesc(&mut desc);
        if desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT
            || (desc.Width, desc.Height) != (width, height)
        {
            return Err("系统未返回预期尺寸的 scRGB 浮点纹理".into());
        }
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging
            .ok_or("无法分配 HDR 回读纹理")?
            .cast::<ID3D11Resource>()?;
        let context = device.GetImmediateContext()?;
        context.CopyResource(&staging, &source.cast::<ID3D11Resource>()?);
        context.Flush();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        loop {
            match context.Map(
                &staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            ) {
                Ok(()) => break,
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                    if Instant::now() >= deadline {
                        return Err("HDR 纹理回读超时（2 秒）".into());
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e.into()),
            }
        }
        let result = convert_mapped(&mapped, width, height, mapping);
        context.Unmap(&staging, 0);
        result
    }
}

// scRGB FP16 uses 1.0 = 80 nits. Negative wide-gamut components are outside
// the output sRGB gamut. A soft shoulder preserves differences above SDR white.
fn positive_half(bits: u16) -> f32 {
    let e = (bits >> 10) & 31;
    let m = bits & 1023;
    if bits & 0x8000 != 0 || (e == 31 && m != 0) {
        return 0.0;
    }
    match e {
        0 => m as f32 / 16_777_216.0,
        31 => 65_504.0,
        _ => f32::from_bits(((e as u32 + 112) << 23) | ((m as u32) << 13)),
    }
}

fn srgb_table() -> &'static [u8; 4097] {
    static TABLE: OnceLock<[u8; 4097]> = OnceLock::new();
    TABLE.get_or_init(|| {
        std::array::from_fn(|i| {
            let x = i as f32 / 4096.0;
            let gamma = if x <= 0.0031308 {
                12.92 * x
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            (gamma * 255.0).round() as u8
        })
    })
}

fn tone_map(row: &[u8], out: &mut [u8], decode: &[f32], encode: &[u8; 4097], hdr: bool) {
    for (src, dst) in row.chunks_exact(8).zip(out.chunks_exact_mut(4)) {
        let linear = |i| decode[u16::from_le_bytes([src[i], src[i + 1]]) as usize];
        let (r, g, b) = (linear(0), linear(2), linear(4));
        let peak = r.max(g).max(b);
        let gain = if hdr && peak > 0.75 {
            let over = peak - 0.75;
            (0.75 + 0.25 * over / (0.25 + over)) / peak
        } else {
            1.0
        };
        let channel = |x: f32| encode[((x * gain).clamp(0.0, 1.0) * 4096.0).round() as usize];
        dst.copy_from_slice(&[channel(b), channel(g), channel(r), 255]);
    }
}

unsafe fn convert_mapped(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    width: u32,
    height: u32,
    mapping: Mapping,
) -> CaptureResult<Vec<u8>> {
    let size = super::pixel_bytes(width, height)?;
    let row_bytes = (width as usize).checked_mul(8).ok_or("HDR 行宽无效")?;
    let pitch = mapped.RowPitch as usize;
    if pitch < row_bytes
        || mapped.pData.is_null()
        || pitch
            .checked_mul(height as usize)
            .is_none_or(|n| n > isize::MAX as usize)
    {
        return Err("浮点纹理行距无效".into());
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(size)
        .map_err(|_| "内存不足，无法转换 HDR 图片")?;
    output.resize(size, 0);
    let decode: Vec<f32> = (0..=u16::MAX)
        .map(|bits| positive_half(bits) / mapping.white)
        .collect();
    let encode = srgb_table();
    for (y, dst) in output.chunks_exact_mut(width as usize * 4).enumerate() {
        // Read only pixels in each row; the GPU may pad RowPitch.
        let src = unsafe {
            std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(y * pitch), row_bytes)
        };
        tone_map(src, dst, &decode, encode, mapping.hdr);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(white: f32, values: &[[u16; 3]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for &[r, g, b] in values {
            for value in [r, g, b, 0x3c00] {
                bytes.extend(value.to_le_bytes());
            }
        }
        let decode: Vec<f32> = (0..=u16::MAX)
            .map(|bits| positive_half(bits) / white)
            .collect();
        let mut out = vec![0; values.len() * 4];
        tone_map(&bytes, &mut out, &decode, srgb_table(), true);
        out
    }

    #[test]
    fn reference_white_follows_each_display_and_highlights_have_detail() {
        let standard = pixels(1., &[[0x3c00; 3], [0x4000; 3], [0x4400; 3]]);
        let brighter = pixels(2., &[[0x4000; 3]]);
        assert_eq!(&standard[..4], &brighter[..]);
        assert!(standard[0] < standard[4] && standard[4] < standard[8]);
        assert_eq!(standard[3], 255);
    }

    #[test]
    fn hdr_gray_primary_negative_and_nan_map_to_valid_srgb() {
        let out = pixels(1., &[[0x3400; 3], [0x3800, 0xfc00, 0x7e00]]);
        assert!((136..=138).contains(&out[0])); // linear 0.25 → sRGB ~137.
        assert_eq!(&out[4..], &[0, 0, 188, 255]);
    }

    #[test]
    fn padded_gpu_rows_and_wide_color_white() {
        let mut raw = [0u8; 32];
        raw[..8].copy_from_slice(&[0, 0x3c, 0, 0x3c, 0, 0x3c, 0, 0x3c]);
        raw[8..16].fill(0xff); // padding is never interpreted as a pixel
        raw[16..24].copy_from_slice(&[0, 0, 0, 0, 0, 0x3c, 0, 0x3c]);
        let mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: raw.as_mut_ptr().cast(),
            RowPitch: 16,
            DepthPitch: 32,
        };
        let out = unsafe {
            convert_mapped(
                &mapped,
                1,
                2,
                Mapping {
                    white: 1.,
                    hdr: false,
                },
            )
        }
        .unwrap();
        assert_eq!(out, [255, 255, 255, 255, 255, 0, 0, 255]);
    }

    // Runs the actual FP16-device/COM/frame-pool path even on an SDR display.
    // It keeps no desktop image and leaves the clipboard alone.
    #[test]
    #[ignore = "requires a logged-in interactive Windows desktop and a WGC-capable GPU"]
    fn live_fp16_monitor() {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
        use windows_sys::Win32::UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let monitor = xcap::Monitor::from_point(0, 0).unwrap();
        let (w, h) = (monitor.width().unwrap(), monitor.height().unwrap());
        let handle = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let color = mapping(
            &display_profiles(),
            &monitor.name().unwrap(),
            handle as usize,
        )
        .unwrap();
        let current = match color {
            Some(Mapping { hdr: true, .. }) => "HDR",
            Some(_) => "WCG",
            None => "SDR (forced FP16 readback)",
        };
        let started = Instant::now();
        let out = capture(
            handle as usize,
            w,
            h,
            color.unwrap_or(Mapping {
                white: 1.,
                hdr: true,
            }),
        )
        .unwrap();
        assert_eq!(out.len(), super::super::pixel_bytes(w, h).unwrap());
        assert!(out.chunks_exact(4).all(|px| px[3] == 255));
        eprintln!(
            "{w}x{h} {current}, opaque BGRA, {:.2}s",
            started.elapsed().as_secs_f64()
        );
    }
}
