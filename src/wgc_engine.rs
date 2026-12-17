//! Single-Device Zero-Copy WGC Capture Engine (3-Buffer Event-Driven)
//! - Runs `Direct3D11CaptureFramePool::CreateFreeThreaded` directly on the caller's
//!   `ID3D11Device` (same GPU device as `GpuNv12Capture` and `IMFDXGIDeviceManager`).
//! - Uses a 3-frame pool so DWM never stalls on high-refresh displays (143/240 Hz).
//! - Swaps only the newest `Direct3D11CaptureFrame` inside `FrameArrived` (zero GPU copies
//!   and zero `Flush()` in the callback) and performs a single-device `CopySubresourceRegion`
//!   when the video encoder requests the latest frame.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{IInspectable, Interface};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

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

struct SendWgcFrame(Direct3D11CaptureFrame);
unsafe impl Send for SendWgcFrame {}

struct SendDirect3DDevice(IDirect3DDevice);
unsafe impl Send for SendDirect3DDevice {}
unsafe impl Sync for SendDirect3DDevice {}

/// Single-device zero-copy WGC backend bridged directly into `GpuNv12Capture`'s D3D11 device.
pub struct WinCaptureGpuSource {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _d3d_winrt_dev: IDirect3DDevice,
    frame_arrived_token: Option<EventRegistrationToken>,
    closed_token: Option<EventRegistrationToken>,
    latest_frame: Arc<Mutex<Option<SendWgcFrame>>>,
    frame_seq: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
    src_box: D3D11_BOX,
    last_copied_seq: u64,
    _ro: RoMtaGuard,
}

impl WinCaptureGpuSource {
    pub fn new(
        dest_dev: &ID3D11Device,
        rx: i32,
        ry: i32,
        rw: u32,
        rh: u32,
        capture_cursor: bool,
    ) -> Result<Self, String> {
        let ro = RoMtaGuard::enter();
        if rw == 0 || rh == 0 {
            return Err("Región inválida 0x0".into());
        }

        unsafe {
            if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
                return Err("WGC GraphicsCaptureSession no soportado".into());
            }

            if let Ok(mt) = dest_dev.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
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

            let dxgi_dev: IDXGIDevice = dest_dev
                .cast()
                .map_err(|e| format!("WGC IDXGIDevice: {}", e))?;
            let insp = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)
                .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice: {}", e))?;
            let d3d_winrt_dev: IDirect3DDevice = insp
                .cast()
                .map_err(|e| format!("IDirect3DDevice cast: {}", e))?;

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
                3,
                pool_sz,
            )
            .map_err(|e| format!("CreateFreeThreaded: 0x{:08x}", e.code().0 as u32))?;

            let session = pool
                .CreateCaptureSession(&item)
                .map_err(|e| format!("CreateCaptureSession: 0x{:08x}", e.code().0 as u32))?;
            let _ = session.SetIsBorderRequired(false);
            let _ = session.SetIsCursorCaptureEnabled(capture_cursor);
            let _ = session.SetIncludeSecondaryWindows(true);

            let latest_frame: Arc<Mutex<Option<SendWgcFrame>>> = Arc::new(Mutex::new(None));
            let frame_seq = Arc::new(AtomicU64::new(0));
            let closed = Arc::new(AtomicBool::new(false));
            let last_size = Arc::new((AtomicI32::new(pool_sz.Width), AtomicI32::new(pool_sz.Height)));

            let closed_cb = Arc::clone(&closed);
            let closed_token = item
                .Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(
                    move |_, _| {
                        closed_cb.store(true, Ordering::Release);
                        Ok(())
                    },
                ))
                .ok();

            let dev_recreate = SendDirect3DDevice(d3d_winrt_dev.clone());
            let latest_cb = Arc::clone(&latest_frame);
            let seq_cb = Arc::clone(&frame_seq);
            let closed_fa = Arc::clone(&closed);
            let last_size_cb = Arc::clone(&last_size);

            let frame_arrived_token = pool
                .FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                    move |pool_ref, _| {
                        if closed_fa.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        let Some(pool) = pool_ref.as_ref() else {
                            return Ok(());
                        };

                        let mut newest: Option<Direct3D11CaptureFrame> = None;
                        while let Ok(f) = pool.TryGetNextFrame() {
                            newest = Some(f);
                        }
                        let Some(frame) = newest else {
                            return Ok(());
                        };

                        if let Ok(content_sz) = frame.ContentSize() {
                            let prev_w = last_size_cb.0.load(Ordering::Relaxed);
                            let prev_h = last_size_cb.1.load(Ordering::Relaxed);
                            if (content_sz.Width != prev_w || content_sz.Height != prev_h)
                                && content_sz.Width > 0
                                && content_sz.Height > 0
                            {
                                drop(frame);
                                let dev_wrap = &dev_recreate;
                                let _ = pool.Recreate(
                                    &dev_wrap.0,
                                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                                    3,
                                    content_sz,
                                );
                                last_size_cb.0.store(content_sz.Width, Ordering::Relaxed);
                                last_size_cb.1.store(content_sz.Height, Ordering::Relaxed);
                                return Ok(());
                            }
                        }

                        if let Ok(mut guard) = latest_cb.lock() {
                            *guard = Some(SendWgcFrame(frame));
                            seq_cb.fetch_add(1, Ordering::Release);
                        }
                        Ok(())
                    },
                ))
                .map_err(|e| format!("FrameArrived: 0x{:08x}", e.code().0 as u32))?;

            session
                .StartCapture()
                .map_err(|e| format!("StartCapture: 0x{:08x}", e.code().0 as u32))?;

            Ok(Self {
                item,
                pool,
                session,
                _d3d_winrt_dev: d3d_winrt_dev,
                frame_arrived_token: Some(frame_arrived_token),
                closed_token,
                latest_frame,
                frame_seq,
                closed,
                src_box,
                last_copied_seq: 0,
                _ro: ro,
            })
        }
    }

    pub fn copy_latest_to(&mut self, dest_ctx: &ID3D11DeviceContext, dest_bgra: &ID3D11Texture2D) -> bool {
        let seq = self.frame_seq.load(Ordering::Acquire);
        if seq == 0 {
            return false;
        }
        if seq != self.last_copied_seq {
            let frame_opt = self.latest_frame.lock().ok().and_then(|mut g| g.take());
            if let Some(SendWgcFrame(frame)) = frame_opt {
                unsafe {
                    if let Ok(surf) = frame.Surface() {
                        if let Ok(acc) = surf.cast::<IDirect3DDxgiInterfaceAccess>() {
                            if let Ok(src_tex) = acc.GetInterface::<ID3D11Texture2D>() {
                                let mut td = D3D11_TEXTURE2D_DESC::default();
                                src_tex.GetDesc(&mut td);
                                let safe_left = self.src_box.left.min(td.Width.saturating_sub(1));
                                let safe_top = self.src_box.top.min(td.Height.saturating_sub(1));
                                let copy_w = self
                                    .src_box
                                    .right
                                    .saturating_sub(self.src_box.left)
                                    .min(td.Width.saturating_sub(safe_left));
                                let copy_h = self
                                    .src_box
                                    .bottom
                                    .saturating_sub(self.src_box.top)
                                    .min(td.Height.saturating_sub(safe_top));
                                if copy_w > 0 && copy_h > 0 {
                                    let safe_box = D3D11_BOX {
                                        left: safe_left,
                                        top: safe_top,
                                        front: 0,
                                        right: safe_left + copy_w,
                                        bottom: safe_top + copy_h,
                                        back: 1,
                                    };
                                    dest_ctx.CopySubresourceRegion(
                                        dest_bgra,
                                        0,
                                        0,
                                        0,
                                        0,
                                        &src_tex,
                                        0,
                                        Some(&safe_box),
                                    );
                                }
                            }
                        }
                    }
                }
                drop(frame);
                self.last_copied_seq = seq;
            }
        }
        true
    }

    pub fn is_finished(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

impl Drop for WinCaptureGpuSource {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Some(tok) = self.frame_arrived_token.take() {
            let _ = self.pool.RemoveFrameArrived(tok);
        }
        if let Some(tok) = self.closed_token.take() {
            let _ = self.item.RemoveClosed(tok);
        }
        if let Ok(mut guard) = self.latest_frame.lock() {
            *guard = None;
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_SDK_VERSION, D3D11_USAGE_DEFAULT,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

    #[test]
    fn wgc_engine_captures_live_shared_gpu_frame() {
        let mut dev = None;
        let mut ctx = None;
        unsafe {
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
            .expect("D3D11CreateDevice hardware");
        }
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        unsafe {
            if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dest_desc = D3D11_TEXTURE2D_DESC {
            Width: 640,
            Height: 360,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut dest_tex = None;
        unsafe {
            dev.CreateTexture2D(&dest_desc, None, Some(&mut dest_tex))
                .expect("CreateTexture2D dest");
        }
        let dest_tex = dest_tex.unwrap();

        let mut src = WinCaptureGpuSource::new(&dev, 0, 0, 640, 360, true)
            .expect("WinCaptureGpuSource::new");

        let start = std::time::Instant::now();
        let mut got = false;
        while start.elapsed() < Duration::from_millis(1500) {
            if src.copy_latest_to(&ctx, &dest_tex) {
                got = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(got, "Single-device WGC did not deliver a GPU frame within 1.5s");
        assert!(src.frame_seq.load(Ordering::Acquire) > 0);
        assert!(!src.is_finished());
        drop(src);
    }
}
