//! Zero-Copy WGC Capture Backend powered by `NiiightmareXD/windows-capture` v2.0.1.
//! - Uses `windows-capture`'s event-driven `Direct3D11CaptureFramePool` / `GraphicsCaptureApi` thread.
//! - Crops and copies each arrived VRAM frame into a ping-pong pair of `D3D11_RESOURCE_MISC_SHARED` textures,
//!   shared directly in VRAM with `screen_recorder.rs`'s `GpuNv12Capture` D3D11 device (`OpenSharedResource`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_RESOURCE_MISC_SHARED,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIResource;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};

use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

#[inline]
unsafe fn com_raw_ptr<T>(obj: &T) -> *mut c_void {
    assert!(std::mem::size_of::<T>() == std::mem::size_of::<*mut c_void>());
    std::ptr::read((obj as *const T).cast::<*mut c_void>())
}

pub struct AuraWgcFlags {
    rw: u32,
    rh: u32,
    src_box: D3D11_BOX,
    front_slot: Arc<AtomicUsize>,
    frame_seq: Arc<AtomicU64>,
    handles_tx: mpsc::Sender<Result<[usize; 2], String>>,
}

pub struct AuraWgcHandler {
    shared_tex: [ID3D11Texture2D; 2],
    src_box: D3D11_BOX,
    front_slot: Arc<AtomicUsize>,
    frame_seq: Arc<AtomicU64>,
}

impl GraphicsCaptureApiHandler for AuraWgcHandler {
    type Flags = AuraWgcFlags;
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let flags = ctx.flags;
        let create_result = (|| -> Result<([ID3D11Texture2D; 2], [usize; 2]), String> {
            let dev_raw = unsafe { com_raw_ptr(&ctx.device) };
            let dev: &ID3D11Device = unsafe {
                ID3D11Device::from_raw_borrowed(&dev_raw)
                    .ok_or_else(|| "ctx.device nulo".to_string())?
            };

            let desc = D3D11_TEXTURE2D_DESC {
                Width: flags.rw,
                Height: flags.rh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };

            let make_shared = || -> Result<(ID3D11Texture2D, usize), String> {
                let mut tex_opt = None;
                unsafe {
                    dev.CreateTexture2D(&desc, None, Some(&mut tex_opt))
                        .map_err(|e| format!("CreateTexture2D shared: 0x{:08x}", e.code().0 as u32))?;
                }
                let tex = tex_opt.ok_or_else(|| "shared tex nulo".to_string())?;
                let res: IDXGIResource = tex
                    .cast()
                    .map_err(|e| format!("cast IDXGIResource: 0x{:08x}", e.code().0 as u32))?;
                let handle = unsafe {
                    res.GetSharedHandle()
                        .map_err(|e| format!("GetSharedHandle: 0x{:08x}", e.code().0 as u32))?
                };
                Ok((tex, handle.0 as usize))
            };

            let (t0, h0) = make_shared()?;
            let (t1, h1) = make_shared()?;
            Ok(([t0, t1], [h0, h1]))
        })();

        match create_result {
            Ok((shared_tex, handles)) => {
                let _ = flags.handles_tx.send(Ok(handles));
                Ok(Self {
                    shared_tex,
                    src_box: flags.src_box,
                    front_slot: flags.front_slot,
                    frame_seq: flags.frame_seq,
                })
            }
            Err(e) => {
                let _ = flags.handles_tx.send(Err(e.clone()));
                Err(e)
            }
        }
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let fw = frame.width();
        let fh = frame.height();
        if fw == 0 || fh == 0 {
            return Ok(());
        }

        let tex_raw = unsafe { com_raw_ptr(frame.as_raw_texture()) };
        let ctx_raw = unsafe { com_raw_ptr(frame.device_context()) };
        let (src_tex, d3d_ctx) = unsafe {
            let t = ID3D11Texture2D::from_raw_borrowed(&tex_raw)
                .ok_or_else(|| "frame texture nulo".to_string())?;
            let c = ID3D11DeviceContext::from_raw_borrowed(&ctx_raw)
                .ok_or_else(|| "frame context nulo".to_string())?;
            (t, c)
        };

        let safe_left = self.src_box.left.min(fw.saturating_sub(1));
        let safe_top = self.src_box.top.min(fh.saturating_sub(1));
        let copy_w = (self.src_box.right.saturating_sub(self.src_box.left)).min(fw.saturating_sub(safe_left));
        let copy_h = (self.src_box.bottom.saturating_sub(self.src_box.top)).min(fh.saturating_sub(safe_top));
        if copy_w == 0 || copy_h == 0 {
            return Ok(());
        }

        let safe_box = D3D11_BOX {
            left: safe_left,
            top: safe_top,
            front: 0,
            right: safe_left + copy_w,
            bottom: safe_top + copy_h,
            back: 1,
        };

        let next_slot = 1 - self.front_slot.load(Ordering::Acquire);
        unsafe {
            d3d_ctx.CopySubresourceRegion(
                &self.shared_tex[next_slot],
                0,
                0,
                0,
                0,
                src_tex,
                0,
                Some(&safe_box),
            );
            d3d_ctx.Flush();
        }
        self.front_slot.store(next_slot, Ordering::Release);
        self.frame_seq.fetch_add(1, Ordering::Release);
        Ok(())
    }
}

/// Zero-copy WGC backend bridged into `screen_recorder.rs`'s `GpuNv12Capture` device via shared DXGI handles.
/// `control` MUST stay first so Drop halts the capture thread cleanly before shared textures release.
pub struct WinCaptureGpuSource {
    control: Option<CaptureControl<AuraWgcHandler, String>>,
    opened_tex: [ID3D11Texture2D; 2],
    front_slot: Arc<AtomicUsize>,
    frame_seq: Arc<AtomicU64>,
    last_copied_seq: u64,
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
        if !GraphicsCaptureApi::is_supported().unwrap_or(false) {
            return Err("windows-capture WGC no soportado".into());
        }
        if rw == 0 || rh == 0 {
            return Err("Región inválida 0x0".into());
        }

        let req_rc = RECT {
            left: rx,
            top: ry,
            right: rx + rw as i32,
            bottom: ry + rh as i32,
        };
        let hmon = unsafe { MonitorFromRect(&req_rc, MONITOR_DEFAULTTONEAREST) };
        if hmon.is_invalid() {
            return Err("MonitorFromRect nulo".into());
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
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

        let cursor_setting = if GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false) {
            if capture_cursor {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            }
        } else {
            CursorCaptureSettings::Default
        };
        let border_setting = if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
            DrawBorderSettings::WithoutBorder
        } else {
            DrawBorderSettings::Default
        };
        let secondary_setting = if GraphicsCaptureApi::is_secondary_windows_supported().unwrap_or(false) {
            SecondaryWindowSettings::Include
        } else {
            SecondaryWindowSettings::Default
        };

        let front_slot = Arc::new(AtomicUsize::new(0));
        let frame_seq = Arc::new(AtomicU64::new(0));
        let (handles_tx, handles_rx) = mpsc::channel();

        let flags = AuraWgcFlags {
            rw,
            rh,
            src_box,
            front_slot: Arc::clone(&front_slot),
            frame_seq: Arc::clone(&frame_seq),
            handles_tx,
        };

        let monitor = Monitor::from_raw_hmonitor(hmon.0 as *mut c_void);
        let settings = Settings::new(
            monitor,
            cursor_setting,
            border_setting,
            secondary_setting,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            flags,
        );

        let control = AuraWgcHandler::start_free_threaded(settings)
            .map_err(|e| format!("windows-capture start: {e}"))?;

        let handles = match handles_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(h)) => h,
            Ok(Err(e)) => {
                let _ = control.stop();
                return Err(e);
            }
            Err(e) => {
                let _ = control.stop();
                return Err(format!("windows-capture init timeout: {e}"));
            }
        };

        let open_tex = |raw_h: usize| -> Result<ID3D11Texture2D, String> {
            let mut t_opt: Option<ID3D11Texture2D> = None;
            unsafe {
                dest_dev
                    .OpenSharedResource(HANDLE(raw_h as *mut c_void), &mut t_opt)
                    .map_err(|e| format!("OpenSharedResource: 0x{:08x}", e.code().0 as u32))?;
            }
            t_opt.ok_or_else(|| "OpenSharedResource nulo".to_string())
        };

        let t0 = match open_tex(handles[0]) {
            Ok(t) => t,
            Err(e) => {
                let _ = control.stop();
                return Err(e);
            }
        };
        let t1 = match open_tex(handles[1]) {
            Ok(t) => t,
            Err(e) => {
                let _ = control.stop();
                return Err(e);
            }
        };

        Ok(Self {
            control: Some(control),
            opened_tex: [t0, t1],
            front_slot,
            frame_seq,
            last_copied_seq: 0,
        })
    }

    pub fn copy_latest_to(&mut self, dest_ctx: &ID3D11DeviceContext, dest_bgra: &ID3D11Texture2D) -> bool {
        let seq = self.frame_seq.load(Ordering::Acquire);
        if seq == 0 {
            return false;
        }
        if seq != self.last_copied_seq {
            let slot = self.front_slot.load(Ordering::Acquire);
            unsafe {
                dest_ctx.CopyResource(dest_bgra, &self.opened_tex[slot]);
            }
            self.last_copied_seq = seq;
        }
        true
    }

    pub fn is_finished(&self) -> bool {
        self.control.as_ref().is_none_or(|c| c.is_finished())
    }
}

impl Drop for WinCaptureGpuSource {
    fn drop(&mut self) {
        if let Some(ctrl) = self.control.take() {
            let _ = ctrl.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    };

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
        assert!(got, "windows-capture WGC did not deliver a shared GPU frame within 1.5s");
        assert!(src.frame_seq.load(Ordering::Acquire) > 0);
        drop(src);
    }
}
