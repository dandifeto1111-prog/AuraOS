//! AuraOS Native 100% Rust Screen Recorder Engine (v6.3 Pro)
//! - Event-driven Windows Graphics Capture via `windows-capture` v2.0.1 shared VRAM textures (`gpu_win_capture_nv12`),
//!   with DXGI Desktop Duplication (`IDXGIOutputDuplication`), native WGC, and GDI fallbacks
//! - Hardware-accelerated MP4 (H.264 High Profile + NV12 via IMFDXGIDeviceManager + AAC-LC 192 kbps)
//! - Variable-duration real-time frame timestamps (1.0x speed guarantee, zero slow-motion)
//! - Native WASAPI System Loopback (eMultimedia/eConsole) + Microphone 16/24/32-bit/float resampler & mixer
//! - Pure-Rust Animated GIF89a LZW encoder (256-color quantized streaming with Netscape loop)

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, IUnknown, Interface, GUID, PCWSTR, VARIANT};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{CloseHandle, BOOL, E_NOTIMPL, HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromRect, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, IAudioCaptureClient, IAudioClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFAttributes,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFSample, IMFSinkWriter, IMFTrackedSample, IMFTransform,
    MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
    MFCreateVideoSampleFromSurface, MFMediaType_Audio, MFMediaType_Video, MFAudioFormat_AAC,
    MFAudioFormat_PCM, MFStartup, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoFormat_RGB32,
    MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709,
    MFVideoTransferMatrix_BT709, CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize, MFT_FRIENDLY_NAME_Attribute,
    MFSTARTUP_NOSOCKET, MF_LOW_LATENCY, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_D3D_MANAGER,
    MF_SINK_WRITER_DISABLE_THROTTLING, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, GetCurrentThread, SetThreadPriority, SetWaitableTimer,
    WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, THREAD_PRIORITY_ABOVE_NORMAL,
    THREAD_PRIORITY_HIGHEST, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetCursorPos, GetIconInfo, SetWindowDisplayAffinity, CURSORINFO,
    CURSOR_SHOWING, DI_NORMAL, ICONINFO, WINDOW_DISPLAY_AFFINITY,
};

const WDA_EXCLUDEFROMCAPTURE: WINDOW_DISPLAY_AFFINITY = WINDOW_DISPLAY_AFFINITY(0x0000_0011);
const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u32 = 2;
const AUDIO_BITS_PER_SAMPLE: u32 = 16;
const EAV_ENC_H264_PROFILE_HIGH: u32 = 100;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_PCM: GUID =
    GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const GPU_NV12_POOL_INIT: usize = 16;
const GPU_NV12_POOL_MAX: usize = 32;

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

struct HighResTimerGuard(bool);

impl HighResTimerGuard {
    fn acquire_1ms() -> Self {
        let ok = unsafe { timeBeginPeriod(1) } == 0;
        Self(ok)
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }
}

struct HighResWaitableTimer(Option<HANDLE>);

impl HighResWaitableTimer {
    fn new() -> Self {
        let h = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
            .filter(|h| !h.is_invalid())
        };
        Self(h)
    }

    fn sleep_until_ns(&self, clock: &PauseClock, target_ns: u64, stop: &AtomicBool) {
        loop {
            if stop.load(Ordering::Acquire) || clock.is_paused() {
                return;
            }
            let active_now = clock.active_ns();
            if active_now >= target_ns {
                return;
            }
            let rem_ns = target_ns - active_now;
            if rem_ns > 1_200_000 {
                let chunk_ns = (rem_ns - 600_000).min(14_000_000);
                if let Some(h) = self.0 {
                    let due_100ns = -((chunk_ns / 100).max(1) as i64);
                    unsafe {
                        if SetWaitableTimer(h, &due_100ns, 0, None, None, false).is_ok() {
                            let _ = WaitForSingleObject(h, 20);
                            continue;
                        }
                    }
                }
                std::thread::sleep(Duration::from_nanos(chunk_ns));
            } else if rem_ns > 600_000 {
                std::thread::yield_now();
            } else {
                while clock.active_ns() < target_ns && !stop.load(Ordering::Acquire) {
                    std::hint::spin_loop();
                }
                return;
            }
        }
    }
}

impl Drop for HighResWaitableTimer {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

struct ComMtaGuard(bool);

impl ComMtaGuard {
    fn enter() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct RoMtaGuard(bool);

impl RoMtaGuard {
    fn enter() -> Self {
        let ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}

impl Drop for RoMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                RoUninitialize();
            }
        }
    }
}

/// Process-wide Media Foundation init kept alive across clips so async MF workqueues
/// and hardware MFT codecs (NVENC) never unload/re-init mid-process.
fn ensure_mf_initialized() -> Result<(), String> {
    static MF_INIT: OnceLock<Result<(), String>> = OnceLock::new();
    MF_INIT
        .get_or_init(|| unsafe {
            let _com = ComMtaGuard::enter();
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("MFStartup falló: 0x{:08x}", e.code().0 as u32))
        })
        .clone()
}

#[inline]
pub fn cfr_frame_slot_ns(frame_idx: u64, fps: u32) -> u64 {
    ((frame_idx as u128 * 1_000_000_000u128) / fps.max(1) as u128) as u64
}

#[inline]
pub fn cfr_frame_ts_and_dur_100ns(frame_idx: u64, fps: u32) -> (i64, i64) {
    let f = fps.max(1) as i128;
    let ts_now = ((frame_idx as i128 * 10_000_000i128) / f) as i64;
    let ts_next = (((frame_idx + 1) as i128 * 10_000_000i128) / f) as i64;
    (ts_now, (ts_next - ts_now).max(1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingFormat {
    Mp4,
    Gif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingQuality {
    Standard,
    High,
    Studio,
}

impl RecordingQuality {
    pub fn from_key(k: &str) -> Self {
        match k.to_ascii_lowercase().as_str() {
            "standard" | "estandar" | "estándar" => Self::Standard,
            "studio" | "pro" | "4k" => Self::Studio,
            _ => Self::High,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::High => "High",
            Self::Studio => "Studio",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Estándar",
            Self::High => "Alta",
            Self::Studio => "Studio",
        }
    }

    pub fn bitrate_for_pixels_and_fps(self, w: u32, h: u32, fps: u32) -> u32 {
        let base_30 = match self {
            Self::Standard => 8_000_000u32,
            Self::High => 16_000_000u32,
            Self::Studio => 28_000_000u32,
        };
        let mut br = if fps >= 50 {
            match self {
                Self::Standard => 12_000_000u32,
                Self::High => 24_000_000u32,
                Self::Studio => 42_000_000u32,
            }
        } else {
            base_30
        };
        let px = (w as u64).saturating_mul(h as u64);
        if px > 2_600_000 {
            br = ((br as u64 * 135) / 100).min(60_000_000) as u32;
        }
        br
    }
}

pub fn resolution_key_to_max_height(key: &str) -> Option<u32> {
    match key.to_ascii_lowercase().as_str() {
        "1080p" => Some(1080),
        "720p" => Some(720),
        _ => None,
    }
}

/// Computes even-aligned H.264 output dimensions preserving aspect ratio with optional max height cap.
pub fn compute_output_dims(src_w: u32, src_h: u32, max_height: Option<u32>) -> (u32, u32) {
    let sw = (src_w.max(64)) & !1;
    let sh = (src_h.max(64)) & !1;
    let Some(mh) = max_height else {
        return (sw, sh);
    };
    if sh <= mh || mh < 64 {
        return (sw, sh);
    }
    let scale = mh as f64 / sh as f64;
    let ow = (((sw as f64 * scale).round() as u32) & !1).max(64);
    let oh = (mh & !1).max(64);
    (ow, oh)
}

/// Converts top-down BGRA (`src_w x src_h`) to packed BT.709 NV12 (`dst_w x dst_h`, even dimensions)
/// with 1:1 fast path and clean area-averaged 2x2 chroma planes.
pub fn bgra_to_nv12(
    src_bgra: &[u8],
    src_w: u32,
    src_h: u32,
    dst_nv12: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    let dw = (dst_w as usize) & !1;
    let dh = (dst_h as usize) & !1;
    let sw = src_w as usize;
    let sh = src_h as usize;
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        return;
    }
    let y_size = dw * dh;
    let uv_size = y_size / 2;
    if src_bgra.len() < sw * sh * 4 || dst_nv12.len() < y_size + uv_size {
        return;
    }
    let (y_plane, uv_plane) = dst_nv12.split_at_mut(y_size);

    #[inline(always)]
    fn rgb_to_y_bt709(b: i32, g: i32, r: i32) -> u8 {
        (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16).clamp(16, 235) as u8
    }

    #[inline(always)]
    fn rgb_to_uv_bt709(b: i32, g: i32, r: i32) -> (u8, u8) {
        let u = (((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
        let v = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
        (u, v)
    }

    if sw == dw && sh == dh {
        let row_bytes = sw * 4;
        for by in 0..(dh / 2) {
            let y0 = by * 2;
            let y1 = y0 + 1;
            let sr0 = &src_bgra[y0 * row_bytes..(y0 + 1) * row_bytes];
            let sr1 = &src_bgra[y1 * row_bytes..(y1 + 1) * row_bytes];
            let (dy0, y_tail) = y_plane[y0 * dw..].split_at_mut(dw);
            let dy1 = &mut y_tail[..dw];
            let duv = &mut uv_plane[by * dw..(by + 1) * dw];

            for bx in 0..(dw / 2) {
                let x0 = bx * 2;
                let x1 = x0 + 1;
                let p00 = x0 * 4;
                let p10 = x1 * 4;

                let (b00, g00, r00) = (sr0[p00] as i32, sr0[p00 + 1] as i32, sr0[p00 + 2] as i32);
                let (b10, g10, r10) = (sr0[p10] as i32, sr0[p10 + 1] as i32, sr0[p10 + 2] as i32);
                let (b01, g01, r01) = (sr1[p00] as i32, sr1[p00 + 1] as i32, sr1[p00 + 2] as i32);
                let (b11, g11, r11) = (sr1[p10] as i32, sr1[p10 + 1] as i32, sr1[p10 + 2] as i32);

                dy0[x0] = rgb_to_y_bt709(b00, g00, r00);
                dy0[x1] = rgb_to_y_bt709(b10, g10, r10);
                dy1[x0] = rgb_to_y_bt709(b01, g01, r01);
                dy1[x1] = rgb_to_y_bt709(b11, g11, r11);

                let ab = (b00 + b10 + b01 + b11 + 2) >> 2;
                let ag = (g00 + g10 + g01 + g11 + 2) >> 2;
                let ar = (r00 + r10 + r01 + r11 + 2) >> 2;
                let (u, v) = rgb_to_uv_bt709(ab, ag, ar);
                duv[x0] = u;
                duv[x0 + 1] = v;
            }
        }
    } else {
        for by in 0..(dh / 2) {
            let y0 = by * 2;
            let y1 = y0 + 1;
            let sy0 = ((y0 * sh) / dh).min(sh - 1);
            let sy1 = ((y1 * sh) / dh).min(sh - 1);
            let sr0 = &src_bgra[sy0 * sw * 4..(sy0 + 1) * sw * 4];
            let sr1 = &src_bgra[sy1 * sw * 4..(sy1 + 1) * sw * 4];
            let (dy0, y_tail) = y_plane[y0 * dw..].split_at_mut(dw);
            let dy1 = &mut y_tail[..dw];
            let duv = &mut uv_plane[by * dw..(by + 1) * dw];

            for bx in 0..(dw / 2) {
                let x0 = bx * 2;
                let x1 = x0 + 1;
                let sx0 = ((x0 * sw) / dw).min(sw - 1) * 4;
                let sx1 = ((x1 * sw) / dw).min(sw - 1) * 4;

                let (b00, g00, r00) = (sr0[sx0] as i32, sr0[sx0 + 1] as i32, sr0[sx0 + 2] as i32);
                let (b10, g10, r10) = (sr0[sx1] as i32, sr0[sx1 + 1] as i32, sr0[sx1 + 2] as i32);
                let (b01, g01, r01) = (sr1[sx0] as i32, sr1[sx0 + 1] as i32, sr1[sx0 + 2] as i32);
                let (b11, g11, r11) = (sr1[sx1] as i32, sr1[sx1 + 1] as i32, sr1[sx1 + 2] as i32);

                dy0[x0] = rgb_to_y_bt709(b00, g00, r00);
                dy0[x1] = rgb_to_y_bt709(b10, g10, r10);
                dy1[x0] = rgb_to_y_bt709(b01, g01, r01);
                dy1[x1] = rgb_to_y_bt709(b11, g11, r11);

                let ab = (b00 + b10 + b01 + b11 + 2) >> 2;
                let ag = (g00 + g10 + g01 + g11 + 2) >> 2;
                let ar = (r00 + r10 + r01 + r11 + 2) >> 2;
                let (u, v) = rgb_to_uv_bt709(ab, ag, ar);
                duv[x0] = u;
                duv[x0 + 1] = v;
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct RecordingConfig {
    pub output_path: PathBuf,
    pub region: (i32, i32, u32, u32),
    pub max_height: Option<u32>,
    pub format: RecordingFormat,
    pub fps: u32,
    pub quality: RecordingQuality,
    pub record_system_audio: bool,
    pub record_mic_audio: bool,
    pub capture_cursor: bool,
    pub highlight_clicks: bool,
}

#[derive(Clone, Debug)]
pub struct RecordingResult {
    pub path: PathBuf,
    pub duration_ms: u64,
    pub frames: u64,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub format: RecordingFormat,
}

/// Excludes an AuraShot overlay window from screen recordings (Windows 10 2004+).
pub fn exclude_window_from_capture(hwnd: HWND) {
    if !hwnd.is_invalid() {
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
}

/// Clamps `(x, y, w, h)` within `(sw, sh)` and aligns width/height to even integers `>= 64`
/// required by H.264 Media Foundation hardware/software encoders.
pub fn align_even_region(x: i32, y: i32, w: u32, h: u32, sw: i32, sh: i32) -> (i32, i32, u32, u32) {
    let max_w = (sw.max(64) as u32) & !1;
    let max_h = (sh.max(64) as u32) & !1;
    let mut cw = (w.clamp(64, max_w)) & !1;
    let mut ch = (h.clamp(64, max_h)) & !1;
    if cw < 64 {
        cw = 64;
    }
    if ch < 64 {
        ch = 64;
    }
    let cx = x.clamp(0, (sw - cw as i32).max(0));
    let cy = y.clamp(0, (sh - ch as i32).max(0));
    (cx, cy, cw, ch)
}

/// Copies a top-down BGRA DIB buffer into a bottom-up RGB32 MediaFoundation sample buffer.
pub fn copy_topdown_to_bottomup(src_bgra: &[u8], dst_rgb32: &mut [u8], width: usize, height: usize) {
    let row_bytes = width.saturating_mul(4);
    if row_bytes == 0 || height == 0 {
        return;
    }
    if src_bgra.len() < row_bytes * height || dst_rgb32.len() < row_bytes * height {
        return;
    }
    for y in 0..height {
        let src_row = &src_bgra[(height - 1 - y) * row_bytes..(height - y) * row_bytes];
        let dst_row = &mut dst_rgb32[y * row_bytes..(y + 1) * row_bytes];
        dst_row.copy_from_slice(src_row);
    }
}

/// Mixes optional system loopback + microphone stereo S16 samples cleanly with i32 saturation
/// and clear voice presence (+25% mic boost).
pub fn mix_pcm_s16_saturated(sys_pcm: &[i16], mic_pcm: &[i16], out: &mut [i16]) -> f32 {
    let mut peak = 0i32;
    for (i, dst) in out.iter_mut().enumerate() {
        let a = sys_pcm.get(i).copied().unwrap_or(0) as i32;
        let b = (mic_pcm.get(i).copied().unwrap_or(0) as i32 * 5) / 4;
        let mixed = (a + b).clamp(i16::MIN as i32, i16::MAX as i32);
        *dst = mixed as i16;
        let abs = mixed.abs();
        if abs > peak {
            peak = abs;
        }
    }
    (peak as f32 / 32767.0).clamp(0.0, 1.0)
}

struct PauseClock {
    start: OnceLock<Instant>,
    armed: AtomicBool,
    paused_at: Mutex<Option<Instant>>,
    paused: AtomicBool,
    accum_pause_ns: AtomicU64,
}

impl PauseClock {
    fn new() -> Self {
        let lock = OnceLock::new();
        let _ = lock.set(Instant::now());
        Self {
            start: lock,
            armed: AtomicBool::new(true),
            paused_at: Mutex::new(None),
            paused: AtomicBool::new(false),
            accum_pause_ns: AtomicU64::new(0),
        }
    }

    fn new_unarmed() -> Self {
        Self {
            start: OnceLock::new(),
            armed: AtomicBool::new(false),
            paused_at: Mutex::new(None),
            paused: AtomicBool::new(false),
            accum_pause_ns: AtomicU64::new(0),
        }
    }

    fn arm_now(&self) {
        let _ = self.start.get_or_init(Instant::now);
        self.armed.store(true, Ordering::Release);
    }

    fn set_paused(&self, pause: bool) {
        let was = self.paused.swap(pause, Ordering::SeqCst);
        if was == pause || !self.armed.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut g) = self.paused_at.lock() {
            if pause {
                *g = Some(Instant::now());
            } else if let Some(t0) = g.take() {
                let d = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                self.accum_pause_ns.fetch_add(d, Ordering::SeqCst);
            }
        }
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn active_ns(&self) -> u64 {
        if !self.armed.load(Ordering::Acquire) {
            return 0;
        }
        let Some(start) = self.start.get() else {
            return 0;
        };
        let total = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let mut paused = self.accum_pause_ns.load(Ordering::Acquire);
        if self.paused.load(Ordering::Acquire) {
            if let Ok(g) = self.paused_at.lock() {
                if let Some(t0) = *g {
                    paused = paused.saturating_add(t0.elapsed().as_nanos() as u64);
                }
            }
        }
        total.saturating_sub(paused)
    }

    fn active_100ns(&self) -> i64 {
        (self.active_ns() / 100) as i64
    }

    fn active_ms(&self) -> u64 {
        self.active_ns() / 1_000_000
    }
}

struct SendWriter(IMFSinkWriter);
unsafe impl Send for SendWriter {}

struct SendSample(IMFSample);
unsafe impl Send for SendSample {}

enum MuxMsg {
    Video(SendSample),
    Audio(SendSample),
}

struct SendD3dDevice {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
}
unsafe impl Send for SendD3dDevice {}

struct DxgiSinkDevice {
    _dev: ID3D11Device,
    _ctx: ID3D11DeviceContext,
    _mgr: IMFDXGIDeviceManager,
}
unsafe impl Send for DxgiSinkDevice {}

pub struct ScreenRecorderHandle {
    cfg: RecordingConfig,
    width: u32,
    height: u32,
    stop: Arc<AtomicBool>,
    clock: Arc<PauseClock>,
    frames_written: Arc<AtomicU64>,
    audio_peak_bits: Arc<AtomicU32>,
    gpu_zero_copy_active: Arc<AtomicBool>,
    tracked_releases: Arc<AtomicU64>,
    gpu_status: Arc<Mutex<String>>,
    error: Arc<Mutex<Option<String>>>,
    video_thread: Option<JoinHandle<()>>,
    audio_thread: Option<JoinHandle<()>>,
    mux_thread: Option<JoinHandle<()>>,
    dxgi_sink_dev: Option<DxgiSinkDevice>,
    _timer_guard: Option<HighResTimerGuard>,
    mf_started: bool,
}

impl ScreenRecorderHandle {
    pub fn start(mut cfg: RecordingConfig) -> Result<Self, String> {
        let (sw, sh) = crate::win32_shell::screen_size();
        let (rx, ry, rw, rh) = align_even_region(cfg.region.0, cfg.region.1, cfg.region.2, cfg.region.3, sw, sh);
        cfg.region = (rx, ry, rw, rh);
        cfg.fps = match cfg.format {
            RecordingFormat::Gif => cfg.fps.clamp(10, 24),
            RecordingFormat::Mp4 => cfg.fps.clamp(24, 60),
        };

        if let Some(parent) = cfg.output_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {}", e))?;
        }

        let (out_w, out_h) = match cfg.format {
            RecordingFormat::Gif => (rw, rh),
            RecordingFormat::Mp4 => compute_output_dims(rw, rh, cfg.max_height),
        };

        let stop = Arc::new(AtomicBool::new(false));
        let frames_written = Arc::new(AtomicU64::new(0));
        let audio_peak_bits = Arc::new(AtomicU32::new(0));
        let gpu_zero_copy_active = Arc::new(AtomicBool::new(false));
        let tracked_releases = Arc::new(AtomicU64::new(0));
        let gpu_status = Arc::new(Mutex::new(String::new()));
        let error = Arc::new(Mutex::new(None));

        match cfg.format {
            RecordingFormat::Gif => {
                let clock = Arc::new(PauseClock::new());
                let stop_c = Arc::clone(&stop);
                let clock_c = Arc::clone(&clock);
                let frames_c = Arc::clone(&frames_written);
                let err_c = Arc::clone(&error);
                let cfg_c = cfg.clone();
                let vt = std::thread::Builder::new()
                    .name("AuraShot-GifRec".into())
                    .spawn(move || {
                        if let Err(e) = run_gif_capture_loop(&cfg_c, &stop_c, &clock_c, &frames_c) {
                            if let Ok(mut g) = err_c.lock() {
                                *g = Some(e);
                            }
                        }
                    })
                    .map_err(|e| format!("spawn gif thread: {}", e))?;

                Ok(Self {
                    cfg,
                    width: rw,
                    height: rh,
                    stop,
                    clock,
                    frames_written,
                    audio_peak_bits,
                    gpu_zero_copy_active,
                    tracked_releases,
                    gpu_status,
                    error,
                    video_thread: Some(vt),
                    audio_thread: None,
                    mux_thread: None,
                    dxgi_sink_dev: None,
                    _timer_guard: None,
                    mf_started: false,
                })
            }
            RecordingFormat::Mp4 => {
                let timer_guard = HighResTimerGuard::acquire_1ms();
                let clock = Arc::new(PauseClock::new_unarmed());

                let _com_start = ComMtaGuard::enter();
                ensure_mf_initialized()?;

                let (writer, video_stream, audio_stream, video_is_nv12, dxgi_sink_dev, enc_name) =
                    setup_mf_sink_writer(&cfg, out_w, out_h)?;

                let d3d_for_video = match dxgi_sink_dev.as_ref() {
                    Some(d) => Some(SendD3dDevice {
                        dev: d._dev.clone(),
                        ctx: d._ctx.clone(),
                    }),
                    None => {
                        if let Ok(mut gs) = gpu_status.lock() {
                            *gs = format!("no_dxgi_sink_dev | enc={}", enc_name);
                        }
                        None
                    }
                };

                let (mux_tx, mux_rx) = mpsc::sync_channel::<MuxMsg>(128);
                let pending_video = Arc::new(AtomicUsize::new(0));

                let mux_thread = {
                    let stop_m = Arc::clone(&stop);
                    let frames_m = Arc::clone(&frames_written);
                    let err_m = Arc::clone(&error);
                    let pending_m = Arc::clone(&pending_video);
                    let send_writer = SendWriter(writer);
                    std::thread::Builder::new()
                        .name("AuraShot-MuxWriter".into())
                        .spawn(move || {
                            let _com_mux = ComMtaGuard::enter();
                            unsafe {
                                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                            }
                            while let Ok(msg) = mux_rx.recv() {
                                match msg {
                                    MuxMsg::Video(sample) => {
                                        pending_m.fetch_sub(1, Ordering::AcqRel);
                                        let res = unsafe { send_writer.0.WriteSample(video_stream, &sample.0) };
                                        if let Err(e) = res {
                                            if let Ok(mut g) = err_m.lock() {
                                                if g.is_none() {
                                                    *g = Some(format!(
                                                        "WriteSample video falló: 0x{:08x}",
                                                        e.code().0 as u32
                                                    ));
                                                }
                                            }
                                            stop_m.store(true, Ordering::Release);
                                            break;
                                        }
                                        frames_m.fetch_add(1, Ordering::Release);
                                    }
                                    MuxMsg::Audio(sample) => {
                                        if let Some(aud_idx) = audio_stream {
                                            let _ = unsafe { send_writer.0.WriteSample(aud_idx, &sample.0) };
                                        }
                                    }
                                }
                            }
                            unsafe {
                                let _ = send_writer.0.Finalize();
                            }
                            drop(send_writer);
                        })
                        .map_err(|e| format!("spawn mux thread: {}", e))?
                };

                let start_barrier = Arc::new(Barrier::new(if audio_stream.is_some() { 2 } else { 1 }));

                let audio_thread = if audio_stream.is_some() {
                    let stop_a = Arc::clone(&stop);
                    let clock_a = Arc::clone(&clock);
                    let peak_a = Arc::clone(&audio_peak_bits);
                    let barrier_a = Arc::clone(&start_barrier);
                    let mux_a = mux_tx.clone();
                    let cap_sys = cfg.record_system_audio;
                    let cap_mic = cfg.record_mic_audio;
                    Some(
                        std::thread::Builder::new()
                            .name("AuraShot-AudioRec".into())
                            .spawn(move || {
                                run_wasapi_audio_loop(
                                    mux_a,
                                    cap_sys,
                                    cap_mic,
                                    &stop_a,
                                    &clock_a,
                                    &peak_a,
                                    &barrier_a,
                                );
                            })
                            .map_err(|e| format!("spawn audio thread: {}", e))?,
                    )
                } else {
                    None
                };

                let stop_v = Arc::clone(&stop);
                let clock_v = Arc::clone(&clock);
                let err_v = Arc::clone(&error);
                let pending_v = Arc::clone(&pending_video);
                let zc_v = Arc::clone(&gpu_zero_copy_active);
                let tr_v = Arc::clone(&tracked_releases);
                let gs_v = Arc::clone(&gpu_status);
                let barrier_v = Arc::clone(&start_barrier);
                let cfg_v = cfg.clone();
                let enc_v = enc_name;
                let vt = std::thread::Builder::new()
                    .name("AuraShot-VidCap".into())
                    .spawn(move || {
                        if let Err(e) = run_mp4_video_loop(
                            &cfg_v,
                            out_w,
                            out_h,
                            video_is_nv12,
                            d3d_for_video,
                            &enc_v,
                            mux_tx,
                            &pending_v,
                            &stop_v,
                            &clock_v,
                            &zc_v,
                            &tr_v,
                            &gs_v,
                            &barrier_v,
                        ) {
                            if let Ok(mut g) = err_v.lock() {
                                if g.is_none() {
                                    *g = Some(e);
                                }
                            }
                            stop_v.store(true, Ordering::Release);
                        }
                    })
                    .map_err(|e| format!("spawn video thread: {}", e))?;

                Ok(Self {
                    cfg,
                    width: out_w,
                    height: out_h,
                    stop,
                    clock,
                    frames_written,
                    audio_peak_bits,
                    gpu_zero_copy_active,
                    tracked_releases,
                    gpu_status,
                    error,
                    video_thread: Some(vt),
                    audio_thread,
                    mux_thread: Some(mux_thread),
                    dxgi_sink_dev,
                    _timer_guard: Some(timer_guard),
                    mf_started: true,
                })
            }
        }
    }

    pub fn is_gpu_zero_copy(&self) -> bool {
        self.gpu_zero_copy_active.load(Ordering::Acquire)
    }

    pub fn tracked_nv12_releases(&self) -> u64 {
        self.tracked_releases.load(Ordering::Acquire)
    }

    pub fn gpu_status_msg(&self) -> String {
        self.gpu_status.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_paused(&self, paused: bool) {
        self.clock.set_paused(paused);
    }

    pub fn is_paused(&self) -> bool {
        self.clock.is_paused()
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.clock.active_ms()
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written.load(Ordering::Acquire)
    }

    pub fn audio_peak(&self) -> f32 {
        f32::from_bits(self.audio_peak_bits.load(Ordering::Acquire))
    }

    pub fn last_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|g| g.clone())
    }

    pub fn stop_and_finalize(mut self) -> Result<RecordingResult, String> {
        let duration_ms = self.clock.active_ms();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.video_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.mux_thread.take() {
            let _ = h.join();
        }
        self.dxgi_sink_dev = None;
        self._timer_guard = None;
        self.mf_started = false;
        let frames = self.frames_written();
        let size_bytes = std::fs::metadata(&self.cfg.output_path).map(|m| m.len()).unwrap_or(0);
        if let Some(err) = self.last_error() {
            let _ = std::fs::remove_file(&self.cfg.output_path);
            return Err(err);
        }
        if frames == 0 || size_bytes == 0 {
            let _ = std::fs::remove_file(&self.cfg.output_path);
            return Err(format!("Grabación vacía (frames={}, size={}B)", frames, size_bytes));
        }
        Ok(RecordingResult {
            path: self.cfg.output_path.clone(),
            duration_ms,
            frames,
            size_bytes,
            width: self.width,
            height: self.height,
            format: self.cfg.format,
        })
    }

    pub fn cancel_and_delete(self) {
        let out = self.cfg.output_path.clone();
        let _ = self.stop_and_finalize();
        let _ = std::fs::remove_file(out);
    }
}

impl Drop for ScreenRecorderHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.video_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.mux_thread.take() {
            let _ = h.join();
        }
        self.dxgi_sink_dev = None;
        self._timer_guard = None;
        self.mf_started = false;
    }
}

fn try_create_dxgi_sink_device() -> Option<(ID3D11Device, ID3D11DeviceContext, IMFDXGIDeviceManager)> {
    unsafe {
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )
        .ok()?;
        let dev = dev?;
        let ctx = ctx?;
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut reset_token = 0u32;
        let mut mgr: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr).ok()?;
        let mgr = mgr?;
        mgr.ResetDevice(&dev, reset_token).ok()?;
        Some((dev, ctx, mgr))
    }
}

fn configure_realtime_h264_encoder(writer: &IMFSinkWriter, stream_idx: u32, fps: u32, bitrate: u32) {
    unsafe {
        let mut raw_codec: *mut std::ffi::c_void = std::ptr::null_mut();
        if writer
            .GetServiceForStream(stream_idx, &GUID::zeroed(), &ICodecAPI::IID, &mut raw_codec)
            .is_ok()
            && !raw_codec.is_null()
        {
            let codec = ICodecAPI::from_raw(raw_codec);
            let _ = codec.SetValue(&CODECAPI_AVEncCommonLowLatency, &VARIANT::from(true));
            let _ = codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
            let _ = codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(fps.max(1).saturating_mul(2)));
            let _ = codec.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &VARIANT::from(33u32));
            let _ = codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(bitrate));
            let max_br = ((bitrate as u64 * 15) / 10).min(80_000_000) as u32;
            let _ = codec.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &VARIANT::from(max_br));
        }
    }
}

fn query_h264_encoder_name(writer: &IMFSinkWriter, stream_idx: u32) -> String {
    unsafe {
        let mut raw_mft: *mut std::ffi::c_void = std::ptr::null_mut();
        if writer
            .GetServiceForStream(stream_idx, &GUID::zeroed(), &IMFTransform::IID, &mut raw_mft)
            .is_ok()
            && !raw_mft.is_null()
        {
            let mft = IMFTransform::from_raw(raw_mft);
            if let Ok(attrs) = mft.GetAttributes() {
                let mut buf = [0u16; 256];
                let mut len = 0u32;
                if attrs
                    .GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, Some(&mut len))
                    .is_ok()
                {
                    let n = (len as usize).min(buf.len());
                    let s = String::from_utf16_lossy(&buf[..n])
                        .trim_matches('\0')
                        .trim()
                        .to_string();
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
        }
    }
    "unknown".to_string()
}

fn is_hardware_encoder_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("nvidia") || low.contains("amd") || low.contains("intel") || low.contains("hardware")
}

fn setup_mf_sink_writer_inner(
    cfg: &RecordingConfig,
    out_w: u32,
    out_h: u32,
    with_colorimetry: bool,
) -> Result<(IMFSinkWriter, u32, Option<u32>, bool, Option<DxgiSinkDevice>, String), String> {
    let fps = cfg.fps;
    let wpath = crate::win32_shell::to_wide(&cfg.output_path.to_string_lossy());

    let mut dxgi_dev_bundle = try_create_dxgi_sink_device();
    let writer = unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        let _ = MFCreateAttributes(&mut attrs, 6);
        if let Some(ref a) = attrs {
            let _ = a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            let _ = a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            if let Some((_, _, ref mgr)) = dxgi_dev_bundle {
                let _ = a.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, mgr);
            }
        }
        match MFCreateSinkWriterFromURL(PCWSTR(wpath.as_ptr()), None, attrs.as_ref()) {
            Ok(w_hw) => w_hw,
            Err(_) => {
                dxgi_dev_bundle = None;
                let mut sw_attrs: Option<IMFAttributes> = None;
                let _ = MFCreateAttributes(&mut sw_attrs, 3);
                if let Some(ref a) = sw_attrs {
                    let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                    let _ = a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
                }
                match MFCreateSinkWriterFromURL(PCWSTR(wpath.as_ptr()), None, sw_attrs.as_ref()) {
                    Ok(w_sw) => w_sw,
                    Err(_) => MFCreateSinkWriterFromURL(PCWSTR(wpath.as_ptr()), None, None)
                        .map_err(|e| format!("MFCreateSinkWriterFromURL falló: 0x{:08x}", e.code().0 as u32))?,
                }
            }
        }
    };

    let bitrate = cfg.quality.bitrate_for_pixels_and_fps(out_w, out_h, fps);
    let (vid_idx, is_nv12) = unsafe {
        let mt_out = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType out: {}", e))?;
        let _ = mt_out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
        let _ = mt_out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264);
        let _ = mt_out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate);
        let _ = mt_out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
        let _ = mt_out.SetUINT64(&MF_MT_FRAME_SIZE, ((out_w as u64) << 32) | (out_h as u64));
        let _ = mt_out.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1);
        let _ = mt_out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1);
        if with_colorimetry {
            let _ = mt_out.SetUINT32(&MF_MT_MPEG2_PROFILE, EAV_ENC_H264_PROFILE_HIGH);
            let _ = mt_out.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = mt_out.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            let _ = mt_out.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        }
        let idx = writer
            .AddStream(&mt_out)
            .map_err(|e| format!("AddStream H264 falló: 0x{:08x}", e.code().0 as u32))?;

        let mt_nv12 = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType nv12: {}", e))?;
        let _ = mt_nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
        let _ = mt_nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12);
        let _ = mt_nv12.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
        let _ = mt_nv12.SetUINT32(&MF_MT_DEFAULT_STRIDE, out_w);
        let _ = mt_nv12.SetUINT64(&MF_MT_FRAME_SIZE, ((out_w as u64) << 32) | (out_h as u64));
        let _ = mt_nv12.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1);
        let _ = mt_nv12.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1);
        if with_colorimetry {
            let _ = mt_nv12.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = mt_nv12.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            let _ = mt_nv12.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        }

        if writer.SetInputMediaType(idx, &mt_nv12, None).is_ok() {
            (idx, true)
        } else {
            let mt_in = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType rgb32: {}", e))?;
            let _ = mt_in.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
            let _ = mt_in.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32);
            let _ = mt_in.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
            let _ = mt_in.SetUINT64(&MF_MT_FRAME_SIZE, ((out_w as u64) << 32) | (out_h as u64));
            let _ = mt_in.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1);
            let _ = mt_in.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1);
            writer
                .SetInputMediaType(idx, &mt_in, None)
                .map_err(|e| format!("SetInputMediaType NV12/RGB32 falló: 0x{:08x}", e.code().0 as u32))?;
            (idx, false)
        }
    };
    configure_realtime_h264_encoder(&writer, vid_idx, fps, bitrate);

    let pre_enc = query_h264_encoder_name(&writer, vid_idx);
    if with_colorimetry && dxgi_dev_bundle.is_some() && !is_hardware_encoder_name(&pre_enc) && pre_enc != "unknown" {
        return Err(format!("fallback_retry_no_colorimetry:{}", pre_enc));
    }

    let aud_idx = if cfg.record_system_audio || cfg.record_mic_audio {
        unsafe {
            let setup_aac = |with_aac_attrs: bool| -> Option<u32> {
                let mt_out = MFCreateMediaType().ok()?;
                mt_out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
                mt_out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).ok()?;
                mt_out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS_PER_SAMPLE).ok()?;
                mt_out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE).ok()?;
                mt_out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS).ok()?;
                mt_out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000).ok()?;
                if with_aac_attrs {
                    let _ = mt_out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0);
                    let _ = mt_out.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29);
                }
                let idx = writer.AddStream(&mt_out).ok()?;

                let mt_in = MFCreateMediaType().ok()?;
                mt_in.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
                mt_in.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).ok()?;
                mt_in.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS_PER_SAMPLE).ok()?;
                mt_in.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE).ok()?;
                mt_in.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS).ok()?;
                let block_align = AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8);
                mt_in.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align).ok()?;
                mt_in
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_SAMPLE_RATE * block_align)
                    .ok()?;
                writer.SetInputMediaType(idx, &mt_in, None).ok()?;
                Some(idx)
            };
            setup_aac(true).or_else(|| setup_aac(false))
        }
    } else {
        None
    };

    unsafe {
        writer
            .BeginWriting()
            .map_err(|e| format!("BeginWriting falló: 0x{:08x}", e.code().0 as u32))?;
    }
    let final_enc = query_h264_encoder_name(&writer, vid_idx);

    let dxgi_sink_dev = dxgi_dev_bundle.map(|(dev, ctx, mgr)| DxgiSinkDevice {
        _dev: dev,
        _ctx: ctx,
        _mgr: mgr,
    });
    Ok((writer, vid_idx, aud_idx, is_nv12, dxgi_sink_dev, final_enc))
}

fn setup_mf_sink_writer(
    cfg: &RecordingConfig,
    out_w: u32,
    out_h: u32,
) -> Result<(IMFSinkWriter, u32, Option<u32>, bool, Option<DxgiSinkDevice>, String), String> {
    match setup_mf_sink_writer_inner(cfg, out_w, out_h, true) {
        Ok(res) => Ok(res),
        Err(e) if e.starts_with("fallback_retry_no_colorimetry:") => {
            setup_mf_sink_writer_inner(cfg, out_w, out_h, false)
        }
        Err(e) => Err(e),
    }
}

struct ClickRipple {
    x: f32,
    y: f32,
    born: Instant,
    right: bool,
}

#[derive(Default)]
struct ClickRippleState {
    prev_lbtn: bool,
    prev_rbtn: bool,
    ripples: Vec<ClickRipple>,
}

impl ClickRippleState {
    fn poll_and_prune(&mut self, width: u32, height: u32, rx: i32, ry: i32) -> bool {
        unsafe {
            let lbtn = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
            let rbtn = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
            if (lbtn && !self.prev_lbtn) || (rbtn && !self.prev_rbtn) {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let px = (pt.x - rx) as f32;
                    let py = (pt.y - ry) as f32;
                    if px >= -24.0
                        && py >= -24.0
                        && px <= width as f32 + 24.0
                        && py <= height as f32 + 24.0
                    {
                        self.ripples.push(ClickRipple {
                            x: px,
                            y: py,
                            born: Instant::now(),
                            right: rbtn && !self.prev_rbtn,
                        });
                    }
                }
            }
            self.prev_lbtn = lbtn;
            self.prev_rbtn = rbtn;
        }
        self.ripples.retain(|r| r.born.elapsed().as_millis() < 340);
        !self.ripples.is_empty()
    }

    fn draw_ripples_on_patch(
        &self,
        patch: &mut [u8],
        origin_x: i32,
        origin_y: i32,
        pw: usize,
        ph: usize,
    ) {
        for rip in &self.ripples {
            let t = (rip.born.elapsed().as_secs_f32() / 0.34).clamp(0.0, 1.0);
            let radius = 8.0 + t * 26.0;
            let alpha = (1.0 - t) * (1.0 - t) * 0.85;
            let col: [f32; 3] = if rip.right { [255.0, 92.0, 124.0] } else { [124.0, 92.0, 255.0] };
            let local_x = rip.x - origin_x as f32;
            let local_y = rip.y - origin_y as f32;
            let x0 = ((local_x - radius - 3.0).floor() as i32).max(0);
            let x1 = ((local_x + radius + 3.0).ceil() as i32).min(pw as i32 - 1);
            let y0 = ((local_y - radius - 3.0).floor() as i32).max(0);
            let y1 = ((local_y + radius + 3.0).ceil() as i32).min(ph as i32 - 1);
            for py in y0..=y1 {
                let dy = py as f32 - local_y;
                for px in x0..=x1 {
                    let dx = px as f32 - local_x;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let ring_cov = (1.0 - (dist - radius).abs() / 2.2).clamp(0.0, 1.0);
                    if ring_cov > 0.01 {
                        let a = alpha * ring_cov;
                        let inv = 1.0 - a;
                        let off = ((py as usize * pw) + px as usize) * 4;
                        patch[off] = (col[0] * a + patch[off] as f32 * inv) as u8;
                        patch[off + 1] = (col[1] * a + patch[off + 1] as f32 * inv) as u8;
                        patch[off + 2] = (col[2] * a + patch[off + 2] as f32 * inv) as u8;
                        patch[off + 3] = 255;
                    }
                }
            }
        }
    }

    fn patch_gpu_texture(
        &self,
        ctx: &ID3D11DeviceContext,
        dst_comp: &ID3D11Texture2D,
        stage_96: &ID3D11Texture2D,
        patch_buf: &mut [u8],
        fw: u32,
        fh: u32,
    ) {
        if self.ripples.is_empty() {
            return;
        }
        for rip in &self.ripples {
            let x0 = ((rip.x - 40.0).floor() as i32).max(0);
            let y0 = ((rip.y - 40.0).floor() as i32).max(0);
            let x1 = (x0 + 84).min(fw as i32);
            let y1 = (y0 + 84).min(fh as i32);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let pw = (x1 - x0) as usize;
            let ph = (y1 - y0) as usize;
            let box_rect = D3D11_BOX {
                left: x0 as u32,
                top: y0 as u32,
                front: 0,
                right: x1 as u32,
                bottom: y1 as u32,
                back: 1,
            };
            unsafe {
                ctx.CopySubresourceRegion(stage_96, 0, 0, 0, 0, dst_comp, 0, Some(&box_rect));
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if ctx.Map(stage_96, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err()
                    || mapped.pData.is_null()
                {
                    continue;
                }
                let spitch = mapped.RowPitch as usize;
                let sbase = mapped.pData as *const u8;
                let dpitch = pw * 4;
                for r in 0..ph {
                    std::ptr::copy_nonoverlapping(
                        sbase.add(r * spitch),
                        patch_buf.as_mut_ptr().add(r * dpitch),
                        dpitch,
                    );
                }
                ctx.Unmap(stage_96, 0);
                self.draw_ripples_on_patch(&mut patch_buf[..dpitch * ph], x0, y0, pw, ph);
                ctx.UpdateSubresource(
                    dst_comp,
                    0,
                    Some(&box_rect),
                    patch_buf.as_ptr() as *const std::ffi::c_void,
                    dpitch as u32,
                    0,
                );
            }
        }
    }

    fn update_and_draw(&mut self, buf: &mut [u8], width: u32, height: u32, rx: i32, ry: i32) {
        if !self.poll_and_prune(width, height, rx, ry) {
            return;
        }
        self.draw_ripples_on_patch(buf, 0, 0, width as usize, height as usize);
    }
}

/// Offscreen 96x96 DIB helper so cursor compositing over DXGI frames locks ZERO screen DCs!
struct CursorOverlayDrawer {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    size: i32,
}

impl CursorOverlayDrawer {
    fn new() -> Option<Self> {
        const SZ: i32 = 96;
        unsafe {
            let mem_dc = CreateCompatibleDC(HDC::default());
            if mem_dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: SZ,
                    biHeight: -SZ,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mem_dc);
                return None;
            };
            if hbmp.is_invalid() || bits.is_null() {
                let _ = DeleteDC(mem_dc);
                return None;
            }
            let old_obj = SelectObject(mem_dc, hbmp);
            Some(Self {
                mem_dc,
                hbmp,
                old_obj,
                bits: bits as *mut u8,
                size: SZ,
            })
        }
    }

    fn draw_on_bgra(&self, bgra: &mut [u8], fw: u32, fh: u32, rx: i32, ry: i32) {
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_err()
                || (ci.flags.0 & CURSOR_SHOWING.0) == 0
                || ci.hCursor.is_invalid()
            {
                return;
            }
            let mut ii = ICONINFO::default();
            let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii).is_ok() {
                if !ii.hbmMask.is_invalid() {
                    let _ = DeleteObject(ii.hbmMask);
                }
                if !ii.hbmColor.is_invalid() {
                    let _ = DeleteObject(ii.hbmColor);
                }
                (ii.xHotspot as i32, ii.yHotspot as i32)
            } else {
                (0, 0)
            };

            let cx = ci.ptScreenPos.x - rx - hx;
            let cy = ci.ptScreenPos.y - ry - hy;
            let sz = self.size;
            if cx + sz <= 0 || cy + sz <= 0 || cx >= fw as i32 || cy >= fh as i32 {
                return;
            }

            let patch_x0 = cx.max(0);
            let patch_y0 = cy.max(0);
            let patch_x1 = (cx + sz).min(fw as i32);
            let patch_y1 = (cy + sz).min(fh as i32);
            let pw = (patch_x1 - patch_x0) as usize;
            let ph = (patch_y1 - patch_y0) as usize;
            if pw == 0 || ph == 0 {
                return;
            }

            let dib_stride = (sz as usize) * 4;
            let dib_slice = std::slice::from_raw_parts_mut(self.bits, dib_stride * sz as usize);
            let off_x_in_dib = (patch_x0 - cx) as usize;
            let off_y_in_dib = (patch_y0 - cy) as usize;

            for row in 0..ph {
                let src_y = patch_y0 as usize + row;
                let s_off = (src_y * fw as usize + patch_x0 as usize) * 4;
                let d_off = ((off_y_in_dib + row) * sz as usize + off_x_in_dib) * 4;
                dib_slice[d_off..d_off + pw * 4].copy_from_slice(&bgra[s_off..s_off + pw * 4]);
            }

            let _ = DrawIconEx(self.mem_dc, 0, 0, ci.hCursor, 0, 0, 0, None, DI_NORMAL);

            for row in 0..ph {
                let src_y = patch_y0 as usize + row;
                let s_off = ((off_y_in_dib + row) * sz as usize + off_x_in_dib) * 4;
                let d_off = (src_y * fw as usize + patch_x0 as usize) * 4;
                bgra[d_off..d_off + pw * 4].copy_from_slice(&dib_slice[s_off..s_off + pw * 4]);
            }
        }
    }

    fn visible_patch_rect(&self, fw: u32, fh: u32, rx: i32, ry: i32) -> Option<(CURSORINFO, i32, i32, i32, i32, i32, i32)> {
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_err()
                || (ci.flags.0 & CURSOR_SHOWING.0) == 0
                || ci.hCursor.is_invalid()
            {
                return None;
            }
            let mut ii = ICONINFO::default();
            let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii).is_ok() {
                if !ii.hbmMask.is_invalid() {
                    let _ = DeleteObject(ii.hbmMask);
                }
                if !ii.hbmColor.is_invalid() {
                    let _ = DeleteObject(ii.hbmColor);
                }
                (ii.xHotspot as i32, ii.yHotspot as i32)
            } else {
                (0, 0)
            };

            let cx = ci.ptScreenPos.x - rx - hx;
            let cy = ci.ptScreenPos.y - ry - hy;
            let sz = self.size;
            if cx + sz <= 0 || cy + sz <= 0 || cx >= fw as i32 || cy >= fh as i32 {
                return None;
            }
            let x0 = cx.max(0);
            let y0 = cy.max(0);
            let x1 = (cx + sz).min(fw as i32);
            let y1 = (cy + sz).min(fh as i32);
            if x1 <= x0 || y1 <= y0 {
                return None;
            }
            Some((ci, cx, cy, x0, y0, x1, y1))
        }
    }

    fn draw_on_gpu_texture(
        &self,
        ctx: &ID3D11DeviceContext,
        dst_comp: &ID3D11Texture2D,
        stage_96: &ID3D11Texture2D,
        info: &(CURSORINFO, i32, i32, i32, i32, i32, i32),
    ) {
        let (ci, cx, cy, x0, y0, x1, y1) = *info;
        let pw = (x1 - x0) as usize;
        let ph = (y1 - y0) as usize;
        let sz = self.size as usize;
        let box_rect = D3D11_BOX {
            left: x0 as u32,
            top: y0 as u32,
            front: 0,
            right: x1 as u32,
            bottom: y1 as u32,
            back: 1,
        };
        unsafe {
            ctx.CopySubresourceRegion(stage_96, 0, 0, 0, 0, dst_comp, 0, Some(&box_rect));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx.Map(stage_96, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err()
                || mapped.pData.is_null()
            {
                return;
            }
            let dib_stride = sz * 4;
            let dib_slice = std::slice::from_raw_parts_mut(self.bits, dib_stride * sz);
            let off_x_in_dib = (x0 - cx) as usize;
            let off_y_in_dib = (y0 - cy) as usize;
            let spitch = mapped.RowPitch as usize;
            let sbase = mapped.pData as *const u8;
            for row in 0..ph {
                let d_off = ((off_y_in_dib + row) * sz + off_x_in_dib) * 4;
                std::ptr::copy_nonoverlapping(
                    sbase.add(row * spitch),
                    dib_slice.as_mut_ptr().add(d_off),
                    pw * 4,
                );
            }
            ctx.Unmap(stage_96, 0);

            let _ = DrawIconEx(self.mem_dc, 0, 0, ci.hCursor, 0, 0, 0, None, DI_NORMAL);

            let src_ptr = self.bits.add((off_y_in_dib * sz + off_x_in_dib) * 4) as *const std::ffi::c_void;
            ctx.UpdateSubresource(dst_comp, 0, Some(&box_rect), src_ptr, dib_stride as u32, 0);
        }
    }
}

impl Drop for CursorOverlayDrawer {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

enum DxgiGrabOutcome {
    FrameUpdated,
    TimeoutNoChange,
    ReinitNeeded,
}

enum GpuCaptureSource {
    WinCapture(crate::wgc_engine::WinCaptureGpuSource),
    Dxgi(IDXGIOutputDuplication),
    Wgc(WgcGpuSource),
}

struct WgcGpuSource {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _d3d_winrt_dev: IDirect3DDevice,
    _ro: RoMtaGuard,
}

impl WgcGpuSource {
    fn new(
        dev: &ID3D11Device,
        rx: i32,
        ry: i32,
        rw: u32,
        rh: u32,
        capture_cursor: bool,
    ) -> Result<(Self, D3D11_BOX), String> {
        let ro = RoMtaGuard::enter();
        unsafe {
            let supported = GraphicsCaptureSession::IsSupported().unwrap_or(false);
            if !supported {
                return Err("WGC GraphicsCaptureSession no soportado".into());
            }

            let req_rc = RECT {
                left: rx,
                top: ry,
                right: rx + rw as i32,
                bottom: ry + rh as i32,
            };
            let hmon = MonitorFromRect(&req_rc, MONITOR_DEFAULTTONEAREST);
            if hmon.is_invalid() {
                return Err("MonitorFromRect nulo".into());
            }
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return Err("GetMonitorInfoW falló".into());
            }
            let mon_w = (mi.rcMonitor.right - mi.rcMonitor.left).max(1) as u32;
            let mon_h = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(1) as u32;

            let dxgi_dev: IDXGIDevice = dev.cast().map_err(|e| format!("WGC IDXGIDevice: {}", e))?;
            let insp = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)
                .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice: {}", e))?;
            let d3d_winrt_dev: IDirect3DDevice =
                insp.cast().map_err(|e| format!("IDirect3DDevice cast: {}", e))?;

            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(|e| format!("IGraphicsCaptureItemInterop: {}", e))?;
            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(hmon)
                .map_err(|e| format!("WGC CreateForMonitor: 0x{:08x}", e.code().0 as u32))?;
            let sz = item.Size().unwrap_or(SizeInt32 {
                Width: mon_w as i32,
                Height: mon_h as i32,
            });
            let pool_sz = SizeInt32 {
                Width: sz.Width.max(rw as i32),
                Height: sz.Height.max(rh as i32),
            };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &d3d_winrt_dev,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                pool_sz,
            )
            .map_err(|e| format!("CreateFreeThreaded: 0x{:08x}", e.code().0 as u32))?;
            let session = pool
                .CreateCaptureSession(&item)
                .map_err(|e| format!("CreateCaptureSession: 0x{:08x}", e.code().0 as u32))?;
            let _ = session.SetIsBorderRequired(false);
            let _ = session.SetIsCursorCaptureEnabled(capture_cursor);
            session
                .StartCapture()
                .map_err(|e| format!("StartCapture: 0x{:08x}", e.code().0 as u32))?;

            let left = (rx - mi.rcMonitor.left).clamp(0, (mon_w as i32 - rw as i32).max(0)) as u32;
            let top = (ry - mi.rcMonitor.top).clamp(0, (mon_h as i32 - rh as i32).max(0)) as u32;
            let src_box = D3D11_BOX {
                left,
                top,
                front: 0,
                right: (left + rw).min(mon_w),
                bottom: (top + rh).min(mon_h),
                back: 1,
            };

            Ok((
                Self {
                    pool,
                    session,
                    _d3d_winrt_dev: d3d_winrt_dev,
                    _ro: ro,
                },
                src_box,
            ))
        }
    }
}

impl Drop for WgcGpuSource {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[implement(IMFAsyncCallback)]
struct Nv12SlotReleaser {
    slot: usize,
    free_slots: Arc<Mutex<VecDeque<usize>>>,
    release_count: Arc<AtomicU64>,
}

impl IMFAsyncCallback_Impl for Nv12SlotReleaser_Impl {
    fn GetParameters(&self, _pdwflags: *mut u32, _pdwqueue: *mut u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(&self, _pasyncresult: Option<&IMFAsyncResult>) -> windows::core::Result<()> {
        self.release_count.fetch_add(1, Ordering::Release);
        if let Ok(mut q) = self.free_slots.lock() {
            q.push_back(self.slot);
        }
        Ok(())
    }
}

/// True Zero-Copy GPU capture + color conversion + scaling pipeline:
/// Same-device WGC / Desktop Duplication
/// -> VRAM BGRA texture -> `ID3D11VideoProcessor` -> Tracked NV12 surface pool (`IMFTrackedSample`).
struct GpuNv12Capture {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    video_dev: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    nv12_desc: D3D11_TEXTURE2D_DESC,
    source: Option<GpuCaptureSource>,
    source_is_wgc: bool,
    capture_cursor: bool,
    clean_bgra: ID3D11Texture2D,
    comp_bgra: ID3D11Texture2D,
    in_clean: ID3D11VideoProcessorInputView,
    in_comp: ID3D11VideoProcessorInputView,
    cursor_stage: ID3D11Texture2D,
    patch_buf: Vec<u8>,
    nv12_textures: Vec<ID3D11Texture2D>,
    nv12_views: Vec<ID3D11VideoProcessorOutputView>,
    nv12_callbacks: Vec<IMFAsyncCallback>,
    free_nv12_slots: Arc<Mutex<VecDeque<usize>>>,
    tracked_releases: Arc<AtomicU64>,
    fallback_ring_idx: usize,
    frame_counter: u32,
    src_box: D3D11_BOX,
    rx: i32,
    ry: i32,
    rw: u32,
    rh: u32,
    out_w: u32,
    out_h: u32,
    has_first_frame: bool,
    last_good_reinit: Instant,
    first_lost_at: Option<Instant>,
}

impl GpuNv12Capture {
    #[allow(clippy::too_many_arguments)]
    fn new(
        dev: ID3D11Device,
        ctx: ID3D11DeviceContext,
        rx: i32,
        ry: i32,
        rw: u32,
        rh: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
        capture_cursor: bool,
        tracked_releases: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        unsafe {
            let video_dev: ID3D11VideoDevice = dev
                .cast()
                .map_err(|e| format!("ID3D11VideoDevice no disponible: {}", e))?;
            let video_ctx: ID3D11VideoContext = ctx
                .cast()
                .map_err(|e| format!("ID3D11VideoContext no disponible: {}", e))?;

            let mut content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: fps.max(1),
                    Denominator: 1,
                },
                InputWidth: rw,
                InputHeight: rh,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: fps.max(1),
                    Denominator: 1,
                },
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let vp_enum: ID3D11VideoProcessorEnumerator = match video_dev
                .CreateVideoProcessorEnumerator(&content_desc)
            {
                Ok(e) => e,
                Err(_) => {
                    content_desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
                    video_dev
                        .CreateVideoProcessorEnumerator(&content_desc)
                        .map_err(|e| format!("CreateVideoProcessorEnumerator: {}", e))?
                }
            };
            let vp = video_dev
                .CreateVideoProcessor(&vp_enum, 0)
                .map_err(|e| format!("CreateVideoProcessor: {}", e))?;

            let src_rc = RECT {
                left: 0,
                top: 0,
                right: rw as i32,
                bottom: rh as i32,
            };
            let dst_rc = RECT {
                left: 0,
                top: 0,
                right: out_w as i32,
                bottom: out_h as i32,
            };
            video_ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src_rc));
            video_ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst_rc));
            // Full-range RGB BT.709 input -> Studio-range YUV BT.709 NV12 output
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (2 << 4),
            };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4),
            };
            video_ctx.VideoProcessorSetStreamColorSpace(&vp, 0, &in_cs);
            video_ctx.VideoProcessorSetOutputColorSpace(&vp, &out_cs);

            let bgra_desc = D3D11_TEXTURE2D_DESC {
                Width: rw,
                Height: rh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut clean_bgra = None;
            dev.CreateTexture2D(&bgra_desc, None, Some(&mut clean_bgra))
                .map_err(|e| format!("CreateTexture2D clean_bgra: {}", e))?;
            let clean_bgra = clean_bgra.ok_or_else(|| "clean_bgra nulo".to_string())?;

            let mut comp_bgra = None;
            dev.CreateTexture2D(&bgra_desc, None, Some(&mut comp_bgra))
                .map_err(|e| format!("CreateTexture2D comp_bgra: {}", e))?;
            let comp_bgra = comp_bgra.ok_or_else(|| "comp_bgra nulo".to_string())?;

            let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut in_clean = None;
            video_dev
                .CreateVideoProcessorInputView(&clean_bgra, &vp_enum, &iv_desc, Some(&mut in_clean))
                .map_err(|e| format!("CreateVideoProcessorInputView clean: {}", e))?;
            let in_clean = in_clean.ok_or_else(|| "in_clean nulo".to_string())?;

            let mut in_comp = None;
            video_dev
                .CreateVideoProcessorInputView(&comp_bgra, &vp_enum, &iv_desc, Some(&mut in_comp))
                .map_err(|e| format!("CreateVideoProcessorInputView comp: {}", e))?;
            let in_comp = in_comp.ok_or_else(|| "in_comp nulo".to_string())?;

            let stage_desc = D3D11_TEXTURE2D_DESC {
                Width: 96,
                Height: 96,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut cursor_stage = None;
            dev.CreateTexture2D(&stage_desc, None, Some(&mut cursor_stage))
                .map_err(|e| format!("CreateTexture2D cursor_stage: {}", e))?;
            let cursor_stage = cursor_stage.ok_or_else(|| "cursor_stage nulo".to_string())?;

            let nv12_desc = D3D11_TEXTURE2D_DESC {
                Width: out_w,
                Height: out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };

            let free_nv12_slots = Arc::new(Mutex::new(VecDeque::with_capacity(GPU_NV12_POOL_MAX)));
            let mut cap = Self {
                dev,
                ctx,
                video_dev,
                video_ctx,
                vp_enum,
                vp,
                nv12_desc,
                source: None,
                source_is_wgc: false,
                capture_cursor,
                clean_bgra,
                comp_bgra,
                in_clean,
                in_comp,
                cursor_stage,
                patch_buf: vec![0u8; 96 * 96 * 4],
                nv12_textures: Vec::with_capacity(GPU_NV12_POOL_MAX),
                nv12_views: Vec::with_capacity(GPU_NV12_POOL_MAX),
                nv12_callbacks: Vec::with_capacity(GPU_NV12_POOL_MAX),
                free_nv12_slots,
                tracked_releases,
                fallback_ring_idx: 0,
                frame_counter: 0,
                src_box: D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: rw,
                    bottom: rh,
                    back: 1,
                },
                rx,
                ry,
                rw,
                rh,
                out_w,
                out_h,
                has_first_frame: false,
                last_good_reinit: Instant::now() - Duration::from_secs(5),
                first_lost_at: None,
            };
            for _ in 0..GPU_NV12_POOL_INIT {
                let slot = cap.alloc_nv12_slot()?;
                if let Ok(mut q) = cap.free_nv12_slots.lock() {
                    q.push_back(slot);
                }
            }
            cap.init_source()?;
            Ok(cap)
        }
    }

    fn alloc_nv12_slot(&mut self) -> Result<usize, String> {
        unsafe {
            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut tex = None;
            self.dev
                .CreateTexture2D(&self.nv12_desc, None, Some(&mut tex))
                .map_err(|e| format!("CreateTexture2D nv12: {}", e))?;
            let tex = tex.ok_or_else(|| "nv12 tex nulo".to_string())?;
            let mut ov = None;
            self.video_dev
                .CreateVideoProcessorOutputView(&tex, &self.vp_enum, &ov_desc, Some(&mut ov))
                .map_err(|e| format!("CreateVideoProcessorOutputView nv12: {}", e))?;
            let ov = ov.ok_or_else(|| "nv12 view nulo".to_string())?;

            let slot = self.nv12_textures.len();
            let cb: IMFAsyncCallback = Nv12SlotReleaser {
                slot,
                free_slots: Arc::clone(&self.free_nv12_slots),
                release_count: Arc::clone(&self.tracked_releases),
            }
            .into();
            self.nv12_textures.push(tex);
            self.nv12_views.push(ov);
            self.nv12_callbacks.push(cb);
            Ok(slot)
        }
    }

    fn release_nv12_slot(&self, slot: usize) {
        if let Ok(mut q) = self.free_nv12_slots.lock() {
            q.push_back(slot);
        }
    }

    fn backend_label(&self) -> &'static str {
        match self.source {
            Some(GpuCaptureSource::WinCapture(_)) => "gpu_wgc_zero_copy_nv12",
            Some(GpuCaptureSource::Wgc(_)) => "gpu_wgc_nv12",
            Some(GpuCaptureSource::Dxgi(_)) => "gpu_dxgi_nv12",
            None => if self.source_is_wgc { "gpu_wgc_nv12" } else { "gpu_dxgi_nv12" },
        }
    }

    fn init_source(&mut self) -> Result<(), String> {
        let wc_err = match crate::wgc_engine::WinCaptureGpuSource::new(
            &self.dev,
            self.rx,
            self.ry,
            self.rw,
            self.rh,
            self.capture_cursor,
        ) {
            Ok(wc) => {
                self.source = Some(GpuCaptureSource::WinCapture(wc));
                self.source_is_wgc = true;
                self.last_good_reinit = Instant::now();
                self.first_lost_at = None;
                return Ok(());
            }
            Err(e) => e,
        };
        let dxgi_err = match self.init_duplication() {
            Ok(()) => {
                self.source_is_wgc = false;
                return Ok(());
            }
            Err(e) => e,
        };
        match WgcGpuSource::new(&self.dev, self.rx, self.ry, self.rw, self.rh, self.capture_cursor) {
            Ok((wgc, src_box)) => {
                self.src_box = src_box;
                self.source = Some(GpuCaptureSource::Wgc(wgc));
                self.source_is_wgc = true;
                self.last_good_reinit = Instant::now();
                self.first_lost_at = None;
                Ok(())
            }
            Err(wgc_err) => Err(format!("{} | {} | {}", wc_err, dxgi_err, wgc_err)),
        }
    }

    fn init_duplication(&mut self) -> Result<(), String> {
        unsafe {
            self.source = None;
            let dxgi_dev: IDXGIDevice = self.dev.cast().map_err(|e| format!("IDXGIDevice: {}", e))?;
            let adapter: IDXGIAdapter = dxgi_dev.GetAdapter().map_err(|e| format!("GetAdapter: {}", e))?;
            let mut idx = 0u32;
            while let Ok(out) = adapter.EnumOutputs(idx) {
                idx += 1;
                if let Ok(od) = out.GetDesc() {
                    let rc = od.DesktopCoordinates;
                    if self.rx >= rc.left
                        && self.ry >= rc.top
                        && self.rx + self.rw as i32 <= rc.right
                        && self.ry + self.rh as i32 <= rc.bottom
                    {
                        let out1: IDXGIOutput1 = out.cast().map_err(|e| format!("IDXGIOutput1: {}", e))?;
                        let dupl = out1
                            .DuplicateOutput(&self.dev)
                            .map_err(|e| format!("DuplicateOutput: 0x{:08x}", e.code().0 as u32))?;
                        self.src_box = D3D11_BOX {
                            left: (self.rx - rc.left) as u32,
                            top: (self.ry - rc.top) as u32,
                            front: 0,
                            right: (self.rx - rc.left) as u32 + self.rw,
                            bottom: (self.ry - rc.top) as u32 + self.rh,
                            back: 1,
                        };
                        self.source = Some(GpuCaptureSource::Dxgi(dupl));
                        self.last_good_reinit = Instant::now();
                        self.first_lost_at = None;
                        return Ok(());
                    }
                }
            }
            Err("Ningún monitor DXGI contiene la región completa".into())
        }
    }

    fn prime_first_frame(&mut self, max_wait: Duration) -> Result<(), String> {
        let t0 = Instant::now();
        while !self.has_first_frame && t0.elapsed() < max_wait {
            self.poll_source()?;
            if !self.has_first_frame {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        if self.has_first_frame {
            Ok(())
        } else {
            Err("gpu_prime_timeout".into())
        }
    }

    fn poll_source(&mut self) -> Result<(), String> {
        if self.source.is_none() {
            if self.last_good_reinit.elapsed() >= Duration::from_millis(50) {
                let _ = self.init_source();
            }
            if self.source.is_none() {
                let lost_long = self
                    .first_lost_at
                    .map(|t| t.elapsed() >= Duration::from_millis(1500))
                    .unwrap_or(true);
                if !self.has_first_frame || lost_long {
                    return Err("gpu_source_none".into());
                }
                return Ok(());
            }
        }

        unsafe {
            match self.source {
                Some(GpuCaptureSource::WinCapture(ref mut wc)) => {
                    if wc.copy_latest_to(&self.ctx, &self.clean_bgra) {
                        self.has_first_frame = true;
                    } else if wc.is_finished() {
                        self.source = None;
                        self.first_lost_at.get_or_insert_with(Instant::now);
                    }
                    Ok(())
                }
                Some(GpuCaptureSource::Wgc(ref wgc)) => {
                    let mut newest = None;
                    for _ in 0..4 {
                        match wgc.pool.TryGetNextFrame() {
                            Ok(f) => newest = Some(f),
                            Err(_) => break,
                        }
                    }
                    if let Some(frame) = newest {
                        if let Ok(surf) = frame.Surface() {
                            if let Ok(acc) = surf.cast::<IDirect3DDxgiInterfaceAccess>() {
                                if let Ok(src_tex) = acc.GetInterface::<ID3D11Texture2D>() {
                                    let mut td = D3D11_TEXTURE2D_DESC::default();
                                    src_tex.GetDesc(&mut td);
                                    let safe_box = D3D11_BOX {
                                        left: self.src_box.left.min(td.Width.saturating_sub(1)),
                                        top: self.src_box.top.min(td.Height.saturating_sub(1)),
                                        front: 0,
                                        right: self.src_box.right.min(td.Width).max(1),
                                        bottom: self.src_box.bottom.min(td.Height).max(1),
                                        back: 1,
                                    };
                                    if safe_box.right > safe_box.left && safe_box.bottom > safe_box.top {
                                        self.ctx.CopySubresourceRegion(
                                            &self.clean_bgra,
                                            0,
                                            0,
                                            0,
                                            0,
                                            &src_tex,
                                            0,
                                            Some(&safe_box),
                                        );
                                        self.has_first_frame = true;
                                    }
                                }
                            }
                        }
                        drop(frame);
                    }
                    Ok(())
                }
                Some(GpuCaptureSource::Dxgi(ref dupl)) => {
                    let timeout = if self.has_first_frame { 0 } else { 8 };
                    let mut access_lost = false;
                    let mut last_err = String::new();
                    for _attempt in 0..2 {
                        let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
                        let mut res: Option<IDXGIResource> = None;
                        match dupl.AcquireNextFrame(timeout, &mut fi, &mut res) {
                            Ok(()) => {
                                if fi.LastPresentTime != 0 || !self.has_first_frame {
                                    if let Some(r) = res {
                                        if let Ok(src_tex) = r.cast::<ID3D11Texture2D>() {
                                            self.ctx.CopySubresourceRegion(
                                                &self.clean_bgra,
                                                0,
                                                0,
                                                0,
                                                0,
                                                &src_tex,
                                                0,
                                                Some(&self.src_box),
                                            );
                                            self.has_first_frame = true;
                                        }
                                    }
                                }
                                let _ = dupl.ReleaseFrame();
                                if fi.AccumulatedFrames <= 1 {
                                    break;
                                }
                            }
                            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => break,
                            Err(e) => {
                                access_lost = true;
                                last_err = format!("AcquireNextFrame:0x{:08x}", e.code().0 as u32);
                                break;
                            }
                        }
                    }
                    if access_lost {
                        self.source = None;
                        self.first_lost_at.get_or_insert_with(Instant::now);
                        if !self.has_first_frame {
                            // Immediately try promoting to WGC on access lost!
                            if let Ok((wgc, src_box)) =
                                WgcGpuSource::new(&self.dev, self.rx, self.ry, self.rw, self.rh, self.capture_cursor)
                            {
                                self.src_box = src_box;
                                self.source = Some(GpuCaptureSource::Wgc(wgc));
                                self.source_is_wgc = true;
                                self.first_lost_at = None;
                                return Ok(());
                            }
                            return Err(last_err);
                        }
                    }
                    Ok(())
                }
                None => Ok(()),
            }
        }
    }

    fn acquire_nv12_sample(
        &mut self,
        cursor_drawer: Option<&CursorOverlayDrawer>,
        ripples: &mut ClickRippleState,
        highlight_clicks: bool,
        ts_100ns: i64,
        dur_100ns: i64,
    ) -> Result<Option<IMFSample>, String> {
        self.poll_source()?;
        if !self.has_first_frame {
            return Ok(None);
        }

        unsafe {
            // WGC already renders native hardware cursor cleanly on GPU texture; only run GDI patch on DXGI!
            let cursor_info = if self.source_is_wgc {
                None
            } else {
                cursor_drawer.and_then(|cd| cd.visible_patch_rect(self.rw, self.rh, self.rx, self.ry))
            };
            let has_ripples = highlight_clicks && ripples.poll_and_prune(self.rw, self.rh, self.rx, self.ry);
            let input_view = if cursor_info.is_some() || has_ripples {
                self.ctx.CopyResource(&self.comp_bgra, &self.clean_bgra);
                if let (Some(cd), Some(ref info)) = (cursor_drawer, cursor_info) {
                    cd.draw_on_gpu_texture(&self.ctx, &self.comp_bgra, &self.cursor_stage, info);
                }
                if has_ripples {
                    ripples.patch_gpu_texture(
                        &self.ctx,
                        &self.comp_bgra,
                        &self.cursor_stage,
                        &mut self.patch_buf,
                        self.rw,
                        self.rh,
                    );
                }
                self.in_comp.clone()
            } else {
                self.in_clean.clone()
            };

            let slot = {
                let popped = self.free_nv12_slots.lock().ok().and_then(|mut q| q.pop_front());
                match popped {
                    Some(s) => s,
                    None if self.nv12_textures.len() < GPU_NV12_POOL_MAX => self.alloc_nv12_slot()?,
                    None => return Ok(None),
                }
            };
            let frame_num = self.frame_counter;
            self.frame_counter = self.frame_counter.wrapping_add(1);

            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: BOOL(1),
                OutputIndex: 0,
                InputFrameOrField: frame_num,
                pInputSurface: ManuallyDrop::new(Some(input_view.clone())),
                ..Default::default()
            }];
            let blt_res = self
                .video_ctx
                .VideoProcessorBlt(&self.vp, &self.nv12_views[slot], frame_num, &streams);
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            if let Err(e) = blt_res {
                self.release_nv12_slot(slot);
                return Err(format!("VideoProcessorBlt:0x{:08x}", e.code().0 as u32));
            }
            self.ctx.Flush();

            let mbuf = MFCreateDXGISurfaceBuffer(
                &ID3D11Texture2D::IID,
                &self.nv12_textures[slot],
                0,
                false,
            )
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer:0x{:08x}", e.code().0 as u32))?;
            let len = mbuf
                .cast::<IMF2DBuffer>()
                .and_then(|b2d| b2d.GetContiguousLength())
                .unwrap_or((self.out_w * self.out_h * 3) / 2);
            mbuf.SetCurrentLength(len)
                .map_err(|e| format!("SetCurrentLength:0x{:08x}", e.code().0 as u32))?;

            if let Ok(sample) = MFCreateVideoSampleFromSurface(Option::<&IUnknown>::None) {
                if sample.AddBuffer(&mbuf).is_ok() {
                    if let Ok(tracked) = sample.cast::<IMFTrackedSample>() {
                        if tracked.SetAllocator(&self.nv12_callbacks[slot], None).is_ok() {
                            let _ = sample.SetSampleTime(ts_100ns);
                            let _ = sample.SetSampleDuration(dur_100ns);
                            return Ok(Some(sample));
                        }
                    }
                }
            }

            self.release_nv12_slot(slot);

            // Fallback on environments without IMFTrackedSample/evr.dll support
            let fb_slot = self.fallback_ring_idx % self.nv12_textures.len();
            self.fallback_ring_idx = self.fallback_ring_idx.wrapping_add(1);
            let fb_buf = if fb_slot == slot {
                mbuf
            } else {
                let mut fb_streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: BOOL(1),
                    OutputIndex: 0,
                    InputFrameOrField: frame_num,
                    pInputSurface: ManuallyDrop::new(Some(input_view.clone())),
                    ..Default::default()
                }];
                let _ = self.video_ctx.VideoProcessorBlt(
                    &self.vp,
                    &self.nv12_views[fb_slot],
                    frame_num,
                    &fb_streams,
                );
                ManuallyDrop::drop(&mut fb_streams[0].pInputSurface);
                self.ctx.Flush();
                let b = MFCreateDXGISurfaceBuffer(
                    &ID3D11Texture2D::IID,
                    &self.nv12_textures[fb_slot],
                    0,
                    false,
                )
                .map_err(|e| format!("MFCreateDXGISurfaceBuffer fb:0x{:08x}", e.code().0 as u32))?;
                let blen = b
                    .cast::<IMF2DBuffer>()
                    .and_then(|b2d| b2d.GetContiguousLength())
                    .unwrap_or((self.out_w * self.out_h * 3) / 2);
                b.SetCurrentLength(blen)
                    .map_err(|e| format!("SetCurrentLength fb:0x{:08x}", e.code().0 as u32))?;
                b
            };
            let sample = MFCreateSample()
                .map_err(|e| format!("MFCreateSample:0x{:08x}", e.code().0 as u32))?;
            let _ = sample.AddBuffer(&fb_buf);
            let _ = sample.SetSampleTime(ts_100ns);
            let _ = sample.SetSampleDuration(dur_100ns);
            Ok(Some(sample))
        }
    }
}

/// Zero-stall GPU Desktop Duplication capturer for high-FPS gaming & desktop capture.
struct DxgiDesktopCapturer {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dupl: Option<IDXGIOutputDuplication>,
    staging: ID3D11Texture2D,
    src_box: D3D11_BOX,
    rx: i32,
    ry: i32,
    rw: u32,
    rh: u32,
    last_good_reinit: Instant,
    has_first_frame: bool,
    bgra: Vec<u8>,
}

impl DxgiDesktopCapturer {
    fn new(rx: i32, ry: i32, rw: u32, rh: u32) -> Result<Self, String> {
        unsafe {
            let mut dev: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
            .map_err(|e| format!("DXGI D3D11CreateDevice: {}", e))?;
            let dev = dev.ok_or_else(|| "D3D11 device nulo".to_string())?;
            let ctx = ctx.ok_or_else(|| "D3D11 context nulo".to_string())?;

            let desc = D3D11_TEXTURE2D_DESC {
                Width: rw,
                Height: rh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(|e| format!("CreateTexture2D staging: {}", e))?;
            let staging = staging.ok_or_else(|| "staging nula".to_string())?;

            let mut cap = Self {
                dev,
                ctx,
                dupl: None,
                staging,
                src_box: D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: rw,
                    bottom: rh,
                    back: 1,
                },
                rx,
                ry,
                rw,
                rh,
                last_good_reinit: Instant::now() - Duration::from_secs(5),
                has_first_frame: false,
                bgra: vec![0u8; (rw as usize) * (rh as usize) * 4],
            };
            cap.init_duplication()?;
            Ok(cap)
        }
    }

    fn init_duplication(&mut self) -> Result<(), String> {
        unsafe {
            self.dupl = None;
            let dxgi_dev: IDXGIDevice = self.dev.cast().map_err(|e| format!("IDXGIDevice: {}", e))?;
            let adapter: IDXGIAdapter = dxgi_dev.GetAdapter().map_err(|e| format!("GetAdapter: {}", e))?;
            let mut idx = 0u32;
            while let Ok(out) = adapter.EnumOutputs(idx) {
                idx += 1;
                if let Ok(od) = out.GetDesc() {
                    let rc = od.DesktopCoordinates;
                    if self.rx >= rc.left
                        && self.ry >= rc.top
                        && self.rx + self.rw as i32 <= rc.right
                        && self.ry + self.rh as i32 <= rc.bottom
                    {
                        let out1: IDXGIOutput1 = out.cast().map_err(|e| format!("IDXGIOutput1: {}", e))?;
                        let dupl = out1
                            .DuplicateOutput(&self.dev)
                            .map_err(|e| format!("DuplicateOutput: 0x{:08x}", e.code().0 as u32))?;
                        self.src_box = D3D11_BOX {
                            left: (self.rx - rc.left) as u32,
                            top: (self.ry - rc.top) as u32,
                            front: 0,
                            right: (self.rx - rc.left) as u32 + self.rw,
                            bottom: (self.ry - rc.top) as u32 + self.rh,
                            back: 1,
                        };
                        self.dupl = Some(dupl);
                        self.has_first_frame = false;
                        self.last_good_reinit = Instant::now();
                        return Ok(());
                    }
                }
            }
            Err("Ningún monitor DXGI contiene la región completa".into())
        }
    }

    fn acquire_bgra(
        &mut self,
        timeout_ms: u32,
        cursor_drawer: Option<&CursorOverlayDrawer>,
        ripples: &mut ClickRippleState,
        highlight_clicks: bool,
    ) -> DxgiGrabOutcome {
        if self.dupl.is_none() {
            if self.last_good_reinit.elapsed() >= Duration::from_millis(500) {
                let _ = self.init_duplication();
            }
            if self.dupl.is_none() {
                return DxgiGrabOutcome::ReinitNeeded;
            }
        }
        let Some(ref dupl) = self.dupl else {
            return DxgiGrabOutcome::ReinitNeeded;
        };

        unsafe {
            let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match dupl.AcquireNextFrame(timeout_ms, &mut fi, &mut res) {
                Ok(()) => {
                    let tex_res: Result<ID3D11Texture2D, _> = res
                        .ok_or_else(|| ())
                        .and_then(|r| r.cast::<ID3D11Texture2D>().map_err(|_| ()));
                    let Ok(src_tex) = tex_res else {
                        let _ = dupl.ReleaseFrame();
                        return DxgiGrabOutcome::ReinitNeeded;
                    };
                    self.ctx.CopySubresourceRegion(
                        &self.staging,
                        0,
                        0,
                        0,
                        0,
                        &src_tex,
                        0,
                        Some(&self.src_box),
                    );
                    let _ = dupl.ReleaseFrame();

                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    if self
                        .ctx
                        .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .is_err()
                        || mapped.pData.is_null()
                    {
                        return DxgiGrabOutcome::ReinitNeeded;
                    }

                    let src_pitch = mapped.RowPitch as usize;
                    let dst_pitch = (self.rw as usize) * 4;
                    let src_base = mapped.pData as *const u8;
                    if src_pitch == dst_pitch {
                        std::ptr::copy_nonoverlapping(
                            src_base,
                            self.bgra.as_mut_ptr(),
                            dst_pitch * self.rh as usize,
                        );
                    } else {
                        for row in 0..self.rh as usize {
                            std::ptr::copy_nonoverlapping(
                                src_base.add(row * src_pitch),
                                self.bgra.as_mut_ptr().add(row * dst_pitch),
                                dst_pitch,
                            );
                        }
                    }
                    self.ctx.Unmap(&self.staging, 0);
                    self.has_first_frame = true;

                    if let Some(cd) = cursor_drawer {
                        cd.draw_on_bgra(&mut self.bgra, self.rw, self.rh, self.rx, self.ry);
                    }
                    if highlight_clicks {
                        ripples.update_and_draw(&mut self.bgra, self.rw, self.rh, self.rx, self.ry);
                    }
                    DxgiGrabOutcome::FrameUpdated
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if self.has_first_frame {
                        DxgiGrabOutcome::TimeoutNoChange
                    } else {
                        DxgiGrabOutcome::ReinitNeeded
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    self.dupl = None;
                    DxgiGrabOutcome::ReinitNeeded
                }
                Err(_) => {
                    self.dupl = None;
                    DxgiGrabOutcome::ReinitNeeded
                }
            }
        }
    }
}

struct PersistentCaptureSurface {
    scr_dc: HDC,
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
    ripples: ClickRippleState,
}

impl PersistentCaptureSurface {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        unsafe {
            let scr_dc = GetDC(HWND::default());
            if scr_dc.is_invalid() {
                return Err("GetDC falló".into());
            }
            let mem_dc = CreateCompatibleDC(scr_dc);
            if mem_dc.is_invalid() {
                ReleaseDC(HWND::default(), scr_dc);
                return Err("CreateCompatibleDC falló".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(scr_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {}", e))?;
            if hbmp.is_invalid() || bits.is_null() {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(HWND::default(), scr_dc);
                return Err("CreateDIBSection nulo".into());
            }
            let old_obj = SelectObject(mem_dc, hbmp);
            Ok(Self {
                scr_dc,
                mem_dc,
                hbmp,
                old_obj,
                bits: bits as *mut u8,
                width,
                height,
                ripples: ClickRippleState::default(),
            })
        }
    }

    fn capture(&mut self, rx: i32, ry: i32, draw_cursor: bool, highlight_clicks: bool) -> &[u8] {
        let byte_len = (self.width as usize) * (self.height as usize) * 4;
        unsafe {
            let _ = BitBlt(
                self.mem_dc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.scr_dc,
                rx,
                ry,
                SRCCOPY,
            );

            if draw_cursor {
                let mut ci = CURSORINFO {
                    cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                if GetCursorInfo(&mut ci).is_ok()
                    && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                    && !ci.hCursor.is_invalid()
                {
                    let mut ii = ICONINFO::default();
                    let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii).is_ok() {
                        if !ii.hbmMask.is_invalid() {
                            let _ = DeleteObject(ii.hbmMask);
                        }
                        if !ii.hbmColor.is_invalid() {
                            let _ = DeleteObject(ii.hbmColor);
                        }
                        (ii.xHotspot as i32, ii.yHotspot as i32)
                    } else {
                        (0, 0)
                    };
                    let _ = DrawIconEx(
                        self.mem_dc,
                        ci.ptScreenPos.x - rx - hx,
                        ci.ptScreenPos.y - ry - hy,
                        ci.hCursor,
                        0,
                        0,
                        0,
                        None,
                        DI_NORMAL,
                    );
                }
            }

            let slice = std::slice::from_raw_parts_mut(self.bits, byte_len);
            if highlight_clicks {
                self.ripples.update_and_draw(slice, self.width, self.height, rx, ry);
            }
            slice
        }
    }
}

impl Drop for PersistentCaptureSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.mem_dc);
            ReleaseDC(HWND::default(), self.scr_dc);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_mp4_video_loop(
    cfg: &RecordingConfig,
    out_w: u32,
    out_h: u32,
    use_nv12: bool,
    d3d_sink: Option<SendD3dDevice>,
    enc_name: &str,
    mux_tx: mpsc::SyncSender<MuxMsg>,
    pending_video: &AtomicUsize,
    stop: &AtomicBool,
    clock: &PauseClock,
    gpu_zero_copy_active: &AtomicBool,
    tracked_releases: &Arc<AtomicU64>,
    gpu_status: &Mutex<String>,
    start_barrier: &Barrier,
) -> Result<(), String> {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let _com_vid = ComMtaGuard::enter();
    let (rx, ry, rw, rh) = cfg.region;

    let mut gpu_cap = if use_nv12 {
        match d3d_sink {
            Some(d) => match GpuNv12Capture::new(
                d.dev,
                d.ctx,
                rx,
                ry,
                rw,
                rh,
                out_w,
                out_h,
                cfg.fps,
                cfg.capture_cursor,
                Arc::clone(tracked_releases),
            ) {
                Ok(mut c) => match c.prime_first_frame(Duration::from_millis(350)) {
                    Ok(()) => {
                        if let Ok(mut gs) = gpu_status.lock() {
                            *gs = format!("{} | enc={}", c.backend_label(), enc_name);
                        }
                        Some(c)
                    }
                    Err(e) => {
                        if let Ok(mut gs) = gpu_status.lock() {
                            *gs = format!("gpu_prime_err({}): {} | enc={}", c.backend_label(), e, enc_name);
                        }
                        None
                    }
                },
                Err(e) => {
                    if let Ok(mut gs) = gpu_status.lock() {
                        *gs = format!("gpu_init_err: {} | enc={}", e, enc_name);
                    }
                    None
                }
            },
            None => None,
        }
    } else {
        if let Ok(mut gs) = gpu_status.lock() {
            *gs = format!("use_nv12=false | enc={}", enc_name);
        }
        None
    };

    let mut dxgi_cap = None;
    let mut gdi_fallback = None;
    let mut fallback_init_err: Option<String> = None;
    if gpu_cap.is_none() {
        dxgi_cap = DxgiDesktopCapturer::new(rx, ry, rw, rh).ok();
        if dxgi_cap.is_none() {
            match PersistentCaptureSurface::new(rw, rh) {
                Ok(surf) => gdi_fallback = Some(surf),
                Err(e) => fallback_init_err = Some(e),
            }
        }
    }
    gpu_zero_copy_active.store(gpu_cap.is_some(), Ordering::Release);

    let cursor_drawer = if cfg.capture_cursor { CursorOverlayDrawer::new() } else { None };
    let mut ripples = ClickRippleState::default();
    let waitable_timer = HighResWaitableTimer::new();

    // Sync exact t=0 QPC origin with audio capture thread after hardware pipelines are ready
    start_barrier.wait();
    clock.arm_now();

    if let Some(err) = fallback_init_err {
        return Err(err);
    }

    let frame_dur_ns = 1_000_000_000u64 / cfg.fps.max(1) as u64;
    let nv12_bytes = (out_w * out_h * 3) / 2;
    let rgb32_bytes = out_w * out_h * 4;
    let sample_bytes = if use_nv12 { nv12_bytes } else { rgb32_bytes };

    let mut cached_encoded_frame = if gpu_cap.is_none() {
        vec![0u8; sample_bytes as usize]
    } else {
        Vec::new()
    };
    let mut has_cached_frame = false;
    let mut frame_idx: u64 = 0;
    let mut last_ts_100ns: i64 = -1;
    let mut last_dur_100ns: i64 = cfr_frame_ts_and_dur_100ns(0, cfg.fps).1;
    let mut pending_send: Option<(IMFSample, i64)> = None;

    const MAX_PENDING_VIDEO: usize = 12;

    while !stop.load(Ordering::Acquire) {
        if clock.is_paused() {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        let target_ns = cfr_frame_slot_ns(frame_idx, cfg.fps);
        let active_now = clock.active_ns();
        if active_now < target_ns {
            waitable_timer.sleep_until_ns(clock, target_ns, stop);
            if stop.load(Ordering::Acquire) || clock.is_paused() {
                continue;
            }
        } else if active_now > target_ns.saturating_add(frame_dur_ns * 3) {
            // Transient OS stall catch-up: jump CFR slot grid forward so video never drifts behind audio
            let caught_idx = ((active_now as u128 * cfg.fps.max(1) as u128) / 1_000_000_000u128) as u64;
            if caught_idx > frame_idx {
                frame_idx = caught_idx;
            }
        }

        // Apply backpressure BEFORE acquiring/blitting GPU NV12 surfaces so no GPU work or timestamps are dropped
        if pending_video.load(Ordering::Acquire) >= MAX_PENDING_VIDEO {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }

        let (raw_ts_100ns, dur_100ns) = cfr_frame_ts_and_dur_100ns(frame_idx, cfg.fps);
        let ts_100ns = raw_ts_100ns.max(last_ts_100ns + 1);
        last_ts_100ns = ts_100ns;
        last_dur_100ns = dur_100ns;

        let acquired_sample: Option<IMFSample> = if let Some(ref mut gcap) = gpu_cap {
            match gcap.acquire_nv12_sample(
                cursor_drawer.as_ref(),
                &mut ripples,
                cfg.highlight_clicks,
                ts_100ns,
                dur_100ns,
            ) {
                Ok(Some(sample)) => Some(sample),
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(e) => {
                    // Graceful downgrade to staging/GDI if DXGI Surface Buffer or GPU VP failed
                    if let Ok(mut gs) = gpu_status.lock() {
                        *gs = format!("gpu_runtime_err: {} | enc={}", e, enc_name);
                    }
                    gpu_cap = None;
                    gpu_zero_copy_active.store(false, Ordering::Release);
                    cached_encoded_frame = vec![0u8; sample_bytes as usize];
                    dxgi_cap = DxgiDesktopCapturer::new(rx, ry, rw, rh).ok();
                    if dxgi_cap.is_none() && gdi_fallback.is_none() {
                        gdi_fallback = PersistentCaptureSurface::new(rw, rh).ok();
                    }
                    None
                }
            }
        } else {
            None
        };

        let sample_to_queue = if let Some(s) = acquired_sample {
            s
        } else {
            let mut need_convert = true;
            let bgra_opt: Option<*const u8> = if let Some(ref mut dxgi) = dxgi_cap {
                match dxgi.acquire_bgra(0, cursor_drawer.as_ref(), &mut ripples, cfg.highlight_clicks) {
                    DxgiGrabOutcome::FrameUpdated => Some(dxgi.bgra.as_ptr()),
                    DxgiGrabOutcome::TimeoutNoChange => {
                        if has_cached_frame {
                            need_convert = false;
                            None
                        } else if dxgi.has_first_frame {
                            Some(dxgi.bgra.as_ptr())
                        } else {
                            std::thread::sleep(Duration::from_millis(2));
                            continue;
                        }
                    }
                    DxgiGrabOutcome::ReinitNeeded => {
                        if gdi_fallback.is_none() {
                            gdi_fallback = PersistentCaptureSurface::new(rw, rh).ok();
                        }
                        gdi_fallback
                            .as_mut()
                            .map(|g| g.capture(rx, ry, cfg.capture_cursor, cfg.highlight_clicks).as_ptr())
                    }
                }
            } else {
                gdi_fallback
                    .as_mut()
                    .map(|g| g.capture(rx, ry, cfg.capture_cursor, cfg.highlight_clicks).as_ptr())
            };

            if need_convert {
                let Some(bgra_ptr) = bgra_opt else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let bgra_slice = unsafe {
                    std::slice::from_raw_parts(bgra_ptr, (rw as usize) * (rh as usize) * 4)
                };
                if use_nv12 {
                    bgra_to_nv12(bgra_slice, rw, rh, &mut cached_encoded_frame, out_w, out_h);
                } else {
                    copy_topdown_to_bottomup(bgra_slice, &mut cached_encoded_frame, out_w as usize, out_h as usize);
                }
                has_cached_frame = true;
            }

            unsafe {
                let Ok(mbuf): Result<IMFMediaBuffer, _> = MFCreateMemoryBuffer(sample_bytes) else {
                    continue;
                };
                let mut ptr = std::ptr::null_mut();
                if mbuf.Lock(&mut ptr, None, None).is_ok() && !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(
                        cached_encoded_frame.as_ptr(),
                        ptr,
                        sample_bytes as usize,
                    );
                    let _ = mbuf.Unlock();
                    let _ = mbuf.SetCurrentLength(sample_bytes);
                } else {
                    continue;
                }
                let Ok(sample): Result<IMFSample, _> = MFCreateSample() else {
                    continue;
                };
                let _ = sample.AddBuffer(&mbuf);
                let _ = sample.SetSampleTime(ts_100ns);
                let _ = sample.SetSampleDuration(dur_100ns);
                sample
            }
        };

        // 1-frame deferred duration stamping: stretch prev sample cleanly across any skipped CFR slot so zero timestamp holes occur
        if let Some((prev_sample, prev_ts)) = pending_send.replace((sample_to_queue, ts_100ns)) {
            let exact_dur = (ts_100ns - prev_ts).max(1);
            unsafe {
                let _ = prev_sample.SetSampleDuration(exact_dur);
            }
            pending_video.fetch_add(1, Ordering::AcqRel);
            if mux_tx.send(MuxMsg::Video(SendSample(prev_sample))).is_err() {
                pending_video.fetch_sub(1, Ordering::AcqRel);
                break;
            }
        }
        frame_idx += 1;
    }

    if let Some((last_sample, _)) = pending_send.take() {
        unsafe {
            let _ = last_sample.SetSampleDuration(last_dur_100ns.max(1));
        }
        pending_video.fetch_add(1, Ordering::AcqRel);
        if mux_tx.send(MuxMsg::Video(SendSample(last_sample))).is_err() {
            pending_video.fetch_sub(1, Ordering::AcqRel);
        }
    }

    drop(gpu_cap);
    drop(dxgi_cap);
    drop(gdi_fallback);
    drop(mux_tx);
    Ok(())
}

/// Exact continuous fractional-phase audio resampler to 48 kHz stereo PCM with ZERO packet truncation drift.
pub struct StreamResampler {
    src_rate: u32,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl StreamResampler {
    pub fn new(src_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(8000),
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.has_prev = false;
    }

    pub fn push_silent_frames(&mut self, frames: usize, out: &mut VecDeque<i16>) {
        if frames == 0 {
            return;
        }
        if self.src_rate == AUDIO_SAMPLE_RATE {
            out.extend(std::iter::repeat(0i16).take(frames * 2));
            self.prev_l = 0.0;
            self.prev_r = 0.0;
            self.has_prev = true;
            return;
        }
        let step = self.src_rate as f64 / AUDIO_SAMPLE_RATE as f64;
        let f_limit = frames as f64;
        while self.phase < f_limit {
            out.push_back(0);
            out.push_back(0);
            self.phase += step;
        }
        self.phase -= f_limit;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.has_prev = true;
    }

    pub unsafe fn push_raw_frames(
        &mut self,
        raw: *const u8,
        frames: usize,
        ch: usize,
        is_float: bool,
        bits: u16,
        out: &mut VecDeque<i16>,
    ) {
        if frames == 0 || ch == 0 || raw.is_null() {
            return;
        }
        let read_f32 = |frame_i: usize, chan: usize| -> f32 {
            let c = chan.min(ch - 1);
            let idx = frame_i * ch + c;
            if is_float && bits == 32 {
                *(raw as *const f32).add(idx)
            } else if !is_float && bits == 32 {
                (*(raw as *const i32).add(idx) as f32) / 2_147_483_648.0
            } else if !is_float && bits == 24 {
                let p = raw.add(idx * 3);
                let b0 = *p as i32;
                let b1 = *p.add(1) as i32;
                let b2 = (*p.add(2) as i8) as i32;
                let val = (b2 << 16) | (b1 << 8) | b0;
                (val as f32) / 8_388_608.0
            } else if !is_float && bits == 16 {
                (*(raw as *const i16).add(idx) as f32) / 32768.0
            } else {
                0.0
            }
        };

        if self.src_rate == AUDIO_SAMPLE_RATE {
            for sf in 0..frames {
                let l = read_f32(sf, 0);
                let r = if ch >= 2 { read_f32(sf, 1) } else { l };
                out.push_back((l.clamp(-1.0, 1.0) * 32767.0) as i16);
                out.push_back((r.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
            self.prev_l = read_f32(frames - 1, 0);
            self.prev_r = if ch >= 2 { read_f32(frames - 1, 1) } else { self.prev_l };
            self.has_prev = true;
            return;
        }

        if !self.has_prev {
            self.prev_l = read_f32(0, 0);
            self.prev_r = if ch >= 2 { read_f32(0, 1) } else { self.prev_l };
            self.has_prev = true;
        }

        let read_lr = |idx: isize| -> (f32, f32) {
            if idx < 0 {
                (self.prev_l, self.prev_r)
            } else {
                let i = (idx as usize).min(frames - 1);
                let l = read_f32(i, 0);
                let r = if ch >= 2 { read_f32(i, 1) } else { l };
                (l, r)
            }
        };

        let step = self.src_rate as f64 / AUDIO_SAMPLE_RATE as f64;
        let f_limit = frames as f64;
        let start_phase = self.phase;
        let mut out_k = 0usize;
        let last_pos;
        loop {
            let p = start_phase + (out_k as f64) * step;
            if p >= f_limit - 1e-9 {
                last_pos = p;
                break;
            }
            let base = p.floor();
            let frac = (p - base) as f32;
            let i0 = (base as isize) - 1;
            let i1 = i0 + 1;
            let (l0, r0) = read_lr(i0);
            let (l1, r1) = read_lr(i1);
            let l = l0 * (1.0 - frac) + l1 * frac;
            let r = r0 * (1.0 - frac) + r1 * frac;
            out.push_back((l.clamp(-1.0, 1.0) * 32767.0) as i16);
            out.push_back((r.clamp(-1.0, 1.0) * 32767.0) as i16);
            out_k += 1;
        }
        self.phase = (last_pos - f_limit).max(0.0);
        self.prev_l = read_f32(frames - 1, 0);
        self.prev_r = if ch >= 2 { read_f32(frames - 1, 1) } else { self.prev_l };
    }
}

struct WasapiCaptureStream {
    client: IAudioClient,
    cap: IAudioCaptureClient,
    channels: u32,
    is_float: bool,
    bits: u16,
    valid_bits: u16,
    mix_fmt_ptr: *mut WAVEFORMATEX,
    resampler: StreamResampler,
}

impl WasapiCaptureStream {
    fn open(loopback: bool) -> Option<Self> {
        unsafe {
            let en: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let flow = if loopback { eRender } else { eCapture };
            let roles = if loopback {
                [eMultimedia, eConsole, eCommunications]
            } else {
                [eConsole, eCommunications, eMultimedia]
            };

            let req_fmt = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM_TAG,
                nChannels: AUDIO_CHANNELS as u16,
                nSamplesPerSec: AUDIO_SAMPLE_RATE,
                nAvgBytesPerSec: AUDIO_SAMPLE_RATE * 4,
                nBlockAlign: 4,
                wBitsPerSample: AUDIO_BITS_PER_SAMPLE as u16,
                cbSize: 0,
            };
            let base_flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
            let autoconv_flags =
                base_flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

            for role in roles {
                let Ok(dev) = en.GetDefaultAudioEndpoint(flow, role) else { continue };

                // Attempt 1: OS shared-mode autoconvert directly to 48kHz stereo S16 PCM (40ms -> 100ms buffer)
                for buf_100ns in [400_000i64, 1_000_000i64] {
                    if let Ok(client1) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                        if client1
                            .Initialize(
                                AUDCLNT_SHAREMODE_SHARED,
                                autoconv_flags,
                                buf_100ns,
                                0,
                                &req_fmt,
                                None,
                            )
                            .is_ok()
                        {
                            if let Ok(cap) = client1.GetService::<IAudioCaptureClient>() {
                                if client1.Start().is_ok() {
                                    return Some(Self {
                                        client: client1,
                                        cap,
                                        channels: AUDIO_CHANNELS,
                                        is_float: false,
                                        bits: 16,
                                        valid_bits: 16,
                                        mix_fmt_ptr: std::ptr::null_mut(),
                                        resampler: StreamResampler::new(AUDIO_SAMPLE_RATE),
                                    });
                                }
                            }
                        }
                    }
                }

                // Attempt 2: FRESH IAudioClient with native endpoint MixFormat (supports 16/24/32-bit int & float!)
                let Ok(client2) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) else { continue };
                let Ok(mix) = client2.GetMixFormat() else { continue };
                let wf = &*mix;
                let channels = wf.nChannels.max(1) as u32;
                let src_rate = wf.nSamplesPerSec.max(8000);
                let bits = wf.wBitsPerSample;
                let (is_float, valid_bits) = if wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG {
                    (true, bits)
                } else if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
                    let ext = &*(mix as *const WAVEFORMATEXTENSIBLE);
                    let sub = ext.SubFormat;
                    let float_fmt = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT || sub.data1 == 3;
                    let vbits = ext.Samples.wValidBitsPerSample;
                    (float_fmt, if vbits > 0 && vbits <= bits { vbits } else { bits })
                } else {
                    (false, bits)
                };

                for buf_100ns in [400_000i64, 1_000_000i64] {
                    if client2
                        .Initialize(AUDCLNT_SHAREMODE_SHARED, base_flags, buf_100ns, 0, mix, None)
                        .is_ok()
                    {
                        if let Ok(cap) = client2.GetService::<IAudioCaptureClient>() {
                            if client2.Start().is_ok() {
                                let _ = KSDATAFORMAT_SUBTYPE_PCM;
                                let _ = valid_bits;
                                return Some(Self {
                                    client: client2,
                                    cap,
                                    channels,
                                    is_float,
                                    bits,
                                    valid_bits,
                                    mix_fmt_ptr: mix,
                                    resampler: StreamResampler::new(src_rate),
                                });
                            }
                        }
                    }
                }
                CoTaskMemFree(Some(mix as *const _));
            }
            None
        }
    }

    fn drain_and_discard(&mut self) {
        self.resampler.reset();
        unsafe {
            loop {
                let Ok(pkt_frames) = self.cap.GetNextPacketSize() else { break };
                if pkt_frames == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if self
                    .cap
                    .GetBuffer(&mut data, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                let _ = self.cap.ReleaseBuffer(num_frames);
            }
        }
    }

    fn drain_into_stereo_48k(&mut self, out: &mut VecDeque<i16>) {
        unsafe {
            loop {
                let Ok(pkt_frames) = self.cap.GetNextPacketSize() else { break };
                if pkt_frames == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if self
                    .cap
                    .GetBuffer(&mut data, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if num_frames > 0 {
                    let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null();
                    if silent {
                        self.resampler.push_silent_frames(num_frames as usize, out);
                    } else {
                        let _ = self.valid_bits;
                        self.resampler.push_raw_frames(
                            data,
                            num_frames as usize,
                            self.channels as usize,
                            self.is_float,
                            self.bits,
                            out,
                        );
                    }
                }
                let _ = self.cap.ReleaseBuffer(num_frames);
            }
        }
    }
}

impl Drop for WasapiCaptureStream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            if !self.mix_fmt_ptr.is_null() {
                CoTaskMemFree(Some(self.mix_fmt_ptr as *const _));
                self.mix_fmt_ptr = std::ptr::null_mut();
            }
        }
    }
}

pub unsafe fn append_converted_frames(
    raw: *const u8,
    frames: usize,
    ch: usize,
    is_float: bool,
    bits: u16,
    _valid_bits: u16,
    src_rate: u32,
    out: &mut VecDeque<i16>,
) {
    let mut rs = StreamResampler::new(src_rate);
    rs.push_raw_frames(raw, frames, ch, is_float, bits, out);
}

#[allow(clippy::too_many_arguments)]
fn run_wasapi_audio_loop(
    mux_tx: mpsc::SyncSender<MuxMsg>,
    cap_sys: bool,
    cap_mic: bool,
    stop: &AtomicBool,
    clock: &PauseClock,
    audio_peak_bits: &AtomicU32,
    start_barrier: &Barrier,
) {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let _com_aud = ComMtaGuard::enter();
    let mut sys_cap = if cap_sys { WasapiCaptureStream::open(true) } else { None };
    let mut mic_cap = if cap_mic { WasapiCaptureStream::open(false) } else { None };
    // Sync exact t=0 QPC origin with video capture thread (then discard warmup audio)
    start_barrier.wait();
    if let Some(ref mut s) = sys_cap {
        s.drain_and_discard();
    }
    if let Some(ref mut m) = mic_cap {
        m.drain_and_discard();
    }
    clock.arm_now();

    let mut sys_q: VecDeque<i16> = VecDeque::with_capacity(AUDIO_SAMPLE_RATE as usize);
    let mut mic_q: VecDeque<i16> = VecDeque::with_capacity(AUDIO_SAMPLE_RATE as usize);

    // 20 ms chunk = 960 stereo frames = 1920 i16 samples = 3840 bytes
    const CHUNK_SAMPLES: usize = 960 * 2;
    const CHUNK_100NS: i64 = 200_000;
    // 25ms read-behind jitter cushion so WASAPI packets arrive before timestamp is emitted (zero silence gaps!)
    const JITTER_LEAD_100NS: i64 = 250_000;
    // Cap buffered audio latency at 65ms (trim back to 25ms, stereo-aligned) to prevent long-term crystal skew
    const MAX_QUEUE_SAMPLES: usize = (AUDIO_SAMPLE_RATE as usize * 2 * 65) / 1000;
    const TRIM_TARGET_SAMPLES: usize = ((AUDIO_SAMPLE_RATE as usize * 2 * 25) / 1000) & !1;

    let mut next_ts_100ns = 0i64;
    let mut sys_buf = vec![0i16; CHUNK_SAMPLES];
    let mut mic_buf = vec![0i16; CHUNK_SAMPLES];
    let mut mixed_buf = vec![0i16; CHUNK_SAMPLES];

    let emit_chunk = |sys_q: &mut VecDeque<i16>,
                      mic_q: &mut VecDeque<i16>,
                      ts_100ns: i64,
                      sys_buf: &mut [i16],
                      mic_buf: &mut [i16],
                      mixed_buf: &mut [i16]|
     -> bool {
        for dst in sys_buf.iter_mut() {
            *dst = sys_q.pop_front().unwrap_or(0);
        }
        for dst in mic_buf.iter_mut() {
            *dst = mic_q.pop_front().unwrap_or(0);
        }
        let peak = mix_pcm_s16_saturated(sys_buf, mic_buf, mixed_buf);
        let prev = f32::from_bits(audio_peak_bits.load(Ordering::Acquire));
        let smooth = (prev * 0.65).max(peak);
        audio_peak_bits.store(smooth.to_bits(), Ordering::Release);

        let byte_len = (CHUNK_SAMPLES * 2) as u32;
        unsafe {
            if let Ok(mbuf) = MFCreateMemoryBuffer(byte_len) {
                let mut ptr = std::ptr::null_mut();
                if mbuf.Lock(&mut ptr, None, None).is_ok() && !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(
                        mixed_buf.as_ptr() as *const u8,
                        ptr,
                        byte_len as usize,
                    );
                    let _ = mbuf.Unlock();
                    let _ = mbuf.SetCurrentLength(byte_len);
                    if let Ok(sample) = MFCreateSample() {
                        let _ = sample.AddBuffer(&mbuf);
                        let _ = sample.SetSampleTime(ts_100ns);
                        let _ = sample.SetSampleDuration(CHUNK_100NS);
                        return mux_tx.send(MuxMsg::Audio(SendSample(sample))).is_ok();
                    }
                }
            }
        }
        true
    };

    while !stop.load(Ordering::Acquire) {
        if let Some(ref mut s) = sys_cap {
            s.drain_into_stereo_48k(&mut sys_q);
        }
        if let Some(ref mut m) = mic_cap {
            m.drain_into_stereo_48k(&mut mic_q);
        }
        if clock.is_paused() {
            sys_q.clear();
            mic_q.clear();
            audio_peak_bits.store(0.0f32.to_bits(), Ordering::Release);
            std::thread::sleep(Duration::from_millis(12));
            continue;
        }

        let active_100ns = clock.active_100ns();
        let mut wrote_any = false;
        while active_100ns >= next_ts_100ns + CHUNK_100NS + JITTER_LEAD_100NS
            && !stop.load(Ordering::Acquire)
        {
            wrote_any = true;
            if !emit_chunk(
                &mut sys_q,
                &mut mic_q,
                next_ts_100ns,
                &mut sys_buf,
                &mut mic_buf,
                &mut mixed_buf,
            ) {
                break;
            }
            next_ts_100ns += CHUNK_100NS;
        }
        if !wrote_any {
            if sys_q.len() > MAX_QUEUE_SAMPLES {
                let drop_cnt = (sys_q.len() - TRIM_TARGET_SAMPLES) & !1;
                sys_q.drain(..drop_cnt);
            }
            if mic_q.len() > MAX_QUEUE_SAMPLES {
                let drop_cnt = (mic_q.len() - TRIM_TARGET_SAMPLES) & !1;
                mic_q.drain(..drop_cnt);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    // Flush final in-flight 20ms tail up to current active clock so audio & video endings align
    if let Some(ref mut s) = sys_cap {
        s.drain_into_stereo_48k(&mut sys_q);
    }
    if let Some(ref mut m) = mic_cap {
        m.drain_into_stereo_48k(&mut mic_q);
    }
    let final_end = clock.active_100ns();
    while next_ts_100ns + (CHUNK_100NS / 2) < final_end {
        if !emit_chunk(
            &mut sys_q,
            &mut mic_q,
            next_ts_100ns,
            &mut sys_buf,
            &mut mic_buf,
            &mut mixed_buf,
        ) {
            break;
        }
        next_ts_100ns += CHUNK_100NS;
    }

    drop(sys_cap);
    drop(mic_cap);
    drop(mux_tx);
}

// ==================== PURE-RUST ANIMATED GIF89a LZW ENCODER ====================

fn build_gif_palette() -> [u8; 256 * 3] {
    let mut pal = [0u8; 256 * 3];
    let levels = [0u8, 51, 102, 153, 204, 255];
    let mut idx = 0usize;
    for &r in &levels {
        for &g in &levels {
            for &b in &levels {
                pal[idx * 3] = r;
                pal[idx * 3 + 1] = g;
                pal[idx * 3 + 2] = b;
                idx += 1;
            }
        }
    }
    // 40 fine grayscale steps in indices 216..256
    for gi in 0..40usize {
        let v = ((gi * 255) / 39) as u8;
        pal[idx * 3] = v;
        pal[idx * 3 + 1] = v;
        pal[idx * 3 + 2] = v;
        idx += 1;
    }
    pal
}

#[inline]
fn quantize_bgr_to_palette(b: u8, g: u8, r: u8) -> u8 {
    let min_c = r.min(g).min(b);
    let max_c = r.max(g).max(b);
    if max_c - min_c <= 6 {
        let luma = (r as u16 * 30 + g as u16 * 59 + b as u16 * 11) / 100;
        let gi = ((luma * 39 + 127) / 255).min(39) as u8;
        return 216 + gi;
    }
    let ri = ((r as u16 * 5 + 127) / 255).min(5) as u8;
    let gi = ((g as u16 * 5 + 127) / 255).min(5) as u8;
    let bi = ((b as u16 * 5 + 127) / 255).min(5) as u8;
    ri * 36 + gi * 6 + bi
}

pub fn quantize_bgra_downsampled(bgra: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut indices = vec![0u8; (dst_w * dst_h) as usize];
    for dy in 0..dst_h {
        let sy = ((dy as u64 * src_h as u64) / dst_h as u64).min((src_h - 1) as u64) as usize;
        for dx in 0..dst_w {
            let sx = ((dx as u64 * src_w as u64) / dst_w as u64).min((src_w - 1) as u64) as usize;
            let off = (sy * src_w as usize + sx) * 4;
            indices[(dy * dst_w + dx) as usize] =
                quantize_bgr_to_palette(bgra[off], bgra[off + 1], bgra[off + 2]);
        }
    }
    indices
}

/// Pure-Rust variable-width GIF LZW encoder returning concatenated data sub-blocks terminated by `0x00`.
pub fn lzw_encode_gif_subblocks(indices: &[u8]) -> Vec<u8> {
    const CLEAR_CODE: u16 = 256;
    const EOI_CODE: u16 = 257;
    const MAX_CODE: u16 = 4096;

    struct BitPacker {
        sub_blocks: Vec<u8>,
        cur_block: Vec<u8>,
        acc: u32,
        bits: u8,
    }
    impl BitPacker {
        fn new() -> Self {
            Self {
                sub_blocks: Vec::with_capacity(4096),
                cur_block: Vec::with_capacity(255),
                acc: 0,
                bits: 0,
            }
        }
        fn push_byte(&mut self, b: u8) {
            self.cur_block.push(b);
            if self.cur_block.len() == 255 {
                self.sub_blocks.push(255);
                self.sub_blocks.extend_from_slice(&self.cur_block);
                self.cur_block.clear();
            }
        }
        fn write_code(&mut self, code: u16, width: u8) {
            self.acc |= (code as u32) << self.bits;
            self.bits += width;
            while self.bits >= 8 {
                self.push_byte((self.acc & 0xFF) as u8);
                self.acc >>= 8;
                self.bits -= 8;
            }
        }
        fn finish(mut self) -> Vec<u8> {
            if self.bits > 0 {
                self.push_byte((self.acc & 0xFF) as u8);
            }
            if !self.cur_block.is_empty() {
                self.sub_blocks.push(self.cur_block.len() as u8);
                self.sub_blocks.extend_from_slice(&self.cur_block);
            }
            self.sub_blocks.push(0); // block terminator
            self.sub_blocks
        }
    }

    let mut bp = BitPacker::new();
    // Open-addressed hash table for (prefix_code << 8 | suffix_byte) -> next_code
    const HT_SIZE: usize = 8192;
    let mut keys = vec![u32::MAX; HT_SIZE];
    let mut vals = vec![0u16; HT_SIZE];

    let mut code_size = 9u8;
    let mut next_code = 258u16;
    bp.write_code(CLEAR_CODE, code_size);

    if indices.is_empty() {
        bp.write_code(EOI_CODE, code_size);
        return bp.finish();
    }

    let mut prefix = indices[0] as u16;
    for &byte in &indices[1..] {
        let key = ((prefix as u32) << 8) | (byte as u32);
        let mut slot = ((key.wrapping_mul(2654435761)) >> 19) as usize & (HT_SIZE - 1);
        let mut found = None;
        while keys[slot] != u32::MAX {
            if keys[slot] == key {
                found = Some(vals[slot]);
                break;
            }
            slot = (slot + 1) & (HT_SIZE - 1);
        }
        if let Some(hit) = found {
            prefix = hit;
        } else {
            bp.write_code(prefix, code_size);
            if next_code < MAX_CODE {
                keys[slot] = key;
                vals[slot] = next_code;
                next_code += 1;
                if next_code > (1u16 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            } else {
                bp.write_code(CLEAR_CODE, code_size);
                keys.fill(u32::MAX);
                next_code = 258;
                code_size = 9;
            }
            prefix = byte as u16;
        }
    }
    bp.write_code(prefix, code_size);
    bp.write_code(EOI_CODE, code_size);
    bp.finish()
}

pub fn write_gif_header<W: Write>(w: &mut W, width: u16, height: u16) -> Result<(), String> {
    let pal = build_gif_palette();
    let mut hdr = Vec::with_capacity(13 + pal.len() + 19);
    hdr.extend_from_slice(b"GIF89a");
    hdr.extend_from_slice(&width.to_le_bytes());
    hdr.extend_from_slice(&height.to_le_bytes());
    // GCT flag=1, color res=7 (8-bit), sort=0, GCT size=7 (2^(7+1)=256 entries)
    hdr.push(0xF7);
    hdr.push(0); // bg color index
    hdr.push(0); // pixel aspect ratio
    hdr.extend_from_slice(&pal);
    // Netscape 2.0 Application Extension (infinite loop)
    hdr.extend_from_slice(&[
        0x21, 0xFF, 0x0B, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0', 0x03,
        0x01, 0x00, 0x00, 0x00,
    ]);
    w.write_all(&hdr).map_err(|e| format!("write gif header: {}", e))
}

pub fn write_gif_frame<W: Write>(
    w: &mut W,
    width: u16,
    height: u16,
    delay_cs: u16,
    indices: &[u8],
) -> Result<(), String> {
    let mut pkt = Vec::with_capacity(20);
    // Graphic Control Extension
    pkt.extend_from_slice(&[0x21, 0xF9, 0x04, 0x04]);
    pkt.extend_from_slice(&delay_cs.to_le_bytes());
    pkt.extend_from_slice(&[0x00, 0x00]);
    // Image Descriptor
    pkt.push(0x2C);
    pkt.extend_from_slice(&0u16.to_le_bytes());
    pkt.extend_from_slice(&0u16.to_le_bytes());
    pkt.extend_from_slice(&width.to_le_bytes());
    pkt.extend_from_slice(&height.to_le_bytes());
    pkt.push(0x00); // no local color table
    pkt.push(8); // LZW minimum code size = 8
    w.write_all(&pkt).map_err(|e| format!("write gif frame desc: {}", e))?;
    let sub_blocks = lzw_encode_gif_subblocks(indices);
    w.write_all(&sub_blocks).map_err(|e| format!("write gif frame lzw: {}", e))
}

fn run_gif_capture_loop(
    cfg: &RecordingConfig,
    stop: &AtomicBool,
    clock: &PauseClock,
    frames_written: &AtomicU64,
) -> Result<(), String> {
    let (rx, ry, rw, rh) = cfg.region;
    let (gw, gh) = if rw > 960 {
        let nh = ((rh as u64 * 960) / rw as u64).max(48) as u32;
        (960u32, (nh & !1).max(48))
    } else {
        (rw, rh)
    };
    let gw16 = gw.min(u16::MAX as u32) as u16;
    let gh16 = gh.min(u16::MAX as u32) as u16;
    let delay_cs = (100u32 / cfg.fps.max(1)).clamp(2, 50) as u16;
    let frame_dur_ns = 1_000_000_000u64 / cfg.fps.max(1) as u64;

    let file = File::create(&cfg.output_path).map_err(|e| format!("create gif: {}", e))?;
    let mut writer = BufWriter::new(file);
    write_gif_header(&mut writer, gw16, gh16)?;

    let mut cap = PersistentCaptureSurface::new(rw, rh)?;
    let mut next_target_ns = 0u64;

    while !stop.load(Ordering::Acquire) {
        if clock.is_paused() {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        let active_now = clock.active_ns();
        if active_now + 1_000_000 < next_target_ns {
            let wait = (next_target_ns - active_now).min(20_000_000);
            std::thread::sleep(Duration::from_nanos(wait));
            continue;
        }
        next_target_ns = active_now.saturating_add(frame_dur_ns);
        let bgra = cap.capture(rx, ry, cfg.capture_cursor, cfg.highlight_clicks);
        let indices = quantize_bgra_downsampled(bgra, rw, rh, gw, gh);
        write_gif_frame(&mut writer, gw16, gh16, delay_cs, &indices)?;
        frames_written.fetch_add(1, Ordering::Release);
    }

    writer.write_all(&[0x3B]).map_err(|e| format!("write gif trailer: {}", e))?;
    writer.flush().map_err(|e| format!("flush gif: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_even_region_clamps_and_enforces_even_dims() {
        assert_eq!(align_even_region(-10, -5, 1919, 1079, 1920, 1080), (0, 0, 1918, 1078));
        assert_eq!(align_even_region(1890, 1050, 200, 200, 1920, 1080), (1720, 880, 200, 200));
        assert_eq!(align_even_region(100, 100, 11, 21, 1920, 1080), (100, 100, 64, 64));
    }

    #[test]
    fn copy_topdown_to_bottomup_reverses_rows_accurately() {
        // 2x2 image: row 0 = blue/green, row 1 = red/white
        let src = vec![
            10, 20, 30, 255, 40, 50, 60, 255,
            70, 80, 90, 255, 255, 255, 255, 255,
        ];
        let mut dst = vec![0u8; 16];
        copy_topdown_to_bottomup(&src, &mut dst, 2, 2);
        assert_eq!(&dst[..8], &src[8..16]);
        assert_eq!(&dst[8..16], &src[..8]);
    }

    #[test]
    fn mix_pcm_s16_saturated_clamps_without_overflow() {
        let sys = [20000i16, -25000, 1000, 0];
        let mic = [20000i16, -20000, -500, 0];
        let mut out = [0i16; 4];
        let peak = mix_pcm_s16_saturated(&sys, &mic, &mut out);
        assert_eq!(out, [32767, -32768, 375, 0]);
        assert!(peak > 0.99);
    }

    #[test]
    fn gif_encoder_produces_valid_gif89a_with_netscape_loop_and_trailer() {
        let mut buf = Vec::new();
        write_gif_header(&mut buf, 4, 4).unwrap();
        let bgra = vec![255u8; 4 * 4 * 4];
        let idx = quantize_bgra_downsampled(&bgra, 4, 4, 4, 4);
        assert_eq!(idx.len(), 16);
        write_gif_frame(&mut buf, 4, 4, 6, &idx).unwrap();
        buf.push(0x3B);
        assert!(buf.starts_with(b"GIF89a"));
        assert!(buf.windows(11).any(|w| w == b"NETSCAPE2.0"));
        assert_eq!(*buf.last().unwrap(), 0x3B);
    }

    #[test]
    fn compute_output_dims_caps_height_and_aligns_even() {
        assert_eq!(compute_output_dims(2560, 1440, None), (2560, 1440));
        assert_eq!(compute_output_dims(2560, 1440, Some(1080)), (1920, 1080));
        assert_eq!(compute_output_dims(1920, 1080, Some(720)), (1280, 720));
        assert_eq!(compute_output_dims(1280, 720, Some(1080)), (1280, 720));
    }

    #[test]
    fn bgra_to_nv12_encodes_bt709_planes_1to1_and_scaled() {
        // Pure white BGRA -> Y near 235, U/V near 128
        let src = vec![255u8; 4 * 4 * 4];
        let mut nv12 = vec![0u8; 4 * 4 * 3 / 2];
        bgra_to_nv12(&src, 4, 4, &mut nv12, 4, 4);
        assert!(nv12[..16].iter().all(|&y| (233..=236).contains(&y)));
        assert!(nv12[16..].iter().all(|&uv| (126..=130).contains(&uv)));

        let mut nv12_scaled = vec![0u8; 2 * 2 * 3 / 2];
        bgra_to_nv12(&src, 4, 4, &mut nv12_scaled, 2, 2);
        assert!(nv12_scaled[..4].iter().all(|&y| (233..=236).contains(&y)));
    }

    #[test]
    fn append_converted_frames_handles_float_24bit_32bit_and_resampling() {
        let mut q = VecDeque::new();
        // 24-bit signed stereo max positive & half negative at 48kHz
        let raw24: [u8; 6] = [0xFF, 0xFF, 0x7F, 0x00, 0x00, 0xC0];
        unsafe {
            append_converted_frames(raw24.as_ptr(), 1, 2, false, 24, 24, 48_000, &mut q);
        }
        assert_eq!(q.len(), 2);
        assert!(q[0] > 32000);
        assert!(q[1] < -16000 && q[1] > -17000);

        // 32-bit int stereo at 44.1kHz -> 48kHz interpolation
        q.clear();
        let raw32: Vec<i32> = (0..441).flat_map(|_| [i32::MAX / 2, i32::MIN / 2]).collect();
        unsafe {
            append_converted_frames(raw32.as_ptr() as *const u8, 441, 2, false, 32, 32, 44_100, &mut q);
        }
        assert_eq!(q.len(), 480 * 2);
        assert!(q[0] > 16000);
        assert!(q[1] < -16000);
    }

    static LIVE_TEST_GUARD: Mutex<()> = Mutex::new(());

    #[test]
    fn test_live_mp4_recording_duration_and_audio_stream() {
        let _lock = LIVE_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        use windows::Win32::Media::MediaFoundation::{
            MFCreateSourceReaderFromURL, MF_PD_DURATION, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
        };
        let tmp = std::env::temp_dir().join(format!("aura_live_rec_test_{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&tmp);

        let cfg = RecordingConfig {
            output_path: tmp.clone(),
            region: (0, 0, 320, 240),
            max_height: None,
            format: RecordingFormat::Mp4,
            fps: 30,
            quality: RecordingQuality::High,
            record_system_audio: true,
            record_mic_audio: true,
            capture_cursor: true,
            highlight_clicks: false,
        };
        let handle = ScreenRecorderHandle::start(cfg).expect("start ScreenRecorderHandle");
        std::thread::sleep(Duration::from_millis(1200));
        let res = handle.stop_and_finalize().expect("stop_and_finalize");
        assert!(res.frames >= 12, "expected >= 12 frames, got {}", res.frames);
        assert!(res.size_bytes > 2048, "MP4 too small: {}", res.size_bytes);

        {
            let _com_test = ComMtaGuard::enter();
            ensure_mf_initialized().expect("MFStartup");
            let wpath = crate::win32_shell::to_wide(&tmp.to_string_lossy());
            let reader = unsafe {
                MFCreateSourceReaderFromURL(PCWSTR(wpath.as_ptr()), None)
                    .expect("MFCreateSourceReaderFromURL on recorded MP4")
            };

            let dur_100ns = unsafe {
                reader
                    .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                    .expect("MF_PD_DURATION")
            };
            let dur_u64 = u64::try_from(&dur_100ns).unwrap_or(0);
            let dur_sec = dur_u64 as f64 / 10_000_000.0;
            assert!(
                (0.6..=2.5).contains(&dur_sec),
                "Expected real-time ~1.2s duration (no slow-motion), got {:.3}s",
                dur_sec
            );

            unsafe {
                assert!(
                    reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0).is_ok(),
                    "Recorded MP4 missing video stream"
                );
                assert!(
                    reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0).is_ok(),
                    "Recorded MP4 missing AAC audio stream"
                );
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn cfr_slot_grid_zero_drift_60fps() {
        let mut prev_ts = -1i64;
        for idx in 0..60_000u64 {
            let (ts, dur) = cfr_frame_ts_and_dur_100ns(idx, 60);
            assert!(ts > prev_ts, "non-monotonic CFR timestamp at {}", idx);
            assert!(dur == 166_666 || dur == 166_667, "bad CFR 60fps duration {} at {}", dur, idx);
            prev_ts = ts;
        }
        let (ts_end, _) = cfr_frame_ts_and_dur_100ns(60_000, 60);
        assert_eq!(ts_end, 10_000_000_000);
    }

    #[test]
    fn stream_resampler_zero_drift_44100_to_48000() {
        // 1,000 packets x 448 stereo float32 frames at 44.1kHz -> exact 487,619 frames at 48kHz
        let mut rs = StreamResampler::new(44_100);
        let mut out = VecDeque::new();
        let pkt: Vec<f32> = (0..448 * 2).map(|i| ((i % 64) as f32 - 32.0) / 64.0).collect();
        for _ in 0..1000 {
            unsafe {
                rs.push_raw_frames(pkt.as_ptr() as *const u8, 448, 2, true, 32, &mut out);
            }
        }
        let out_frames = out.len() / 2;
        let expected = ((448_000u64 * 48_000) / 44_100) as usize; // 487_619
        assert!(
            (out_frames as isize - expected as isize).abs() <= 2,
            "resampler drifted: got {} frames vs expected {}",
            out_frames,
            expected
        );
    }

    #[test]
    fn test_live_60fps_smoothness_and_av_sync() {
        let _lock = LIVE_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        use windows::Win32::Media::MediaFoundation::{
            MFCreateSourceReaderFromURL, MF_SOURCE_READER_ALL_STREAMS,
            MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            MF_SOURCE_READERF_ENDOFSTREAM,
        };
        let tmp = std::env::temp_dir().join(format!("aura_live_60fps_sync_{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&tmp);

        let cfg = RecordingConfig {
            output_path: tmp.clone(),
            region: (0, 0, 1920, 1080),
            max_height: None,
            format: RecordingFormat::Mp4,
            fps: 60,
            quality: RecordingQuality::High,
            record_system_audio: true,
            record_mic_audio: true,
            capture_cursor: true,
            highlight_clicks: false,
        };
        let handle = ScreenRecorderHandle::start(cfg).expect("start 60fps handle");
        std::thread::sleep(Duration::from_millis(1800));
        let zero_copy = handle.is_gpu_zero_copy();
        let tracked_releases = handle.tracked_nv12_releases();
        let gpu_msg = handle.gpu_status_msg();
        println!("PRE_FINALIZE: zero_copy={} tracked_releases={} gpu_status='{}'", zero_copy, tracked_releases, gpu_msg);
        let res = handle.stop_and_finalize().expect("stop_and_finalize 60fps");

        let mut vid_ts: Vec<i64> = Vec::new();
        let mut aud_ts: Vec<i64> = Vec::new();
        {
            let _com_test = ComMtaGuard::enter();
            ensure_mf_initialized().expect("MFStartup");
            unsafe {
                let wpath = crate::win32_shell::to_wide(&tmp.to_string_lossy());
                let reader = MFCreateSourceReaderFromURL(PCWSTR(wpath.as_ptr()), None)
                    .expect("MFCreateSourceReaderFromURL");
                let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, true);

                let first_v = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
                loop {
                    let mut flags = 0u32;
                    let mut ts = 0i64;
                    let mut samp = None;
                    if reader
                        .ReadSample(first_v, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut samp))
                        .is_err()
                        || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0
                    {
                        break;
                    }
                    if samp.is_some() {
                        vid_ts.push(ts);
                    }
                }

                let first_a = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
                loop {
                    let mut flags = 0u32;
                    let mut ts = 0i64;
                    let mut samp = None;
                    if reader
                        .ReadSample(first_a, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut samp))
                        .is_err()
                        || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0
                    {
                        break;
                    }
                    if samp.is_some() {
                        aud_ts.push(ts);
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);

        let max_gap_ms = vid_ts
            .windows(2)
            .map(|w| (w[1] - w[0]) as f64 / 10_000.0)
            .fold(0.0f64, f64::max);
        let first_v_ms = vid_ts.first().copied().unwrap_or(0) as f64 / 10_000.0;
        let first_a_ms = aud_ts.first().copied().unwrap_or(0) as f64 / 10_000.0;
        let last_v_ms = vid_ts.last().copied().unwrap_or(0) as f64 / 10_000.0;
        let last_a_ms = aud_ts.last().copied().unwrap_or(0) as f64 / 10_000.0;
        let start_delta_ms = (first_v_ms - first_a_ms).abs();
        let end_delta_ms = (last_v_ms - last_a_ms).abs();
        println!(
            "LIVE_60FPS_BENCHMARK: gpu_zero_copy={} tracked_releases={} gpu_status='{}' frames={} vid_samples={} aud_samples={} max_gap_ms={:.2} start_delta_ms={:.2} end_delta_ms={:.2} size={}B",
            zero_copy, tracked_releases, gpu_msg, res.frames, vid_ts.len(), aud_ts.len(), max_gap_ms, start_delta_ms, end_delta_ms, res.size_bytes
        );

        assert!(zero_copy, "Expected GPU Zero-Copy pipeline to be active on hardware GPU (status='{}')", gpu_msg);
        assert!(tracked_releases > 0, "Expected IMFTrackedSample to recycle NV12 textures (status='{}')", gpu_msg);
        assert!(vid_ts.len() >= 95, "Expected >=95 frames in 1.8s@60fps, got {}", vid_ts.len());
        assert!(max_gap_ms <= 25.0, "Video frame gap spiked to {:.2}ms (status='{}')", max_gap_ms, gpu_msg);
        assert!(start_delta_ms <= 35.0, "Audio/video startup delta too large: {:.2}ms", start_delta_ms);
        assert!(end_delta_ms <= 60.0, "Audio/video end drift too large: {:.2}ms", end_delta_ms);
    }
}
