//! MP4 recording that never leaves the graphics card: Windows.Graphics.Capture hands over a
//! texture, the video processor turns the cropped part into NV12, the hardware H.264 encoder
//! of Media Foundation takes it from video memory. Anything unexpected before the recording
//! is under way falls back to the GDI path in `record.rs`.

use crate::Image;
use crate::audio::Mixer;
use crate::dup::{copy_frame, find_output};
use crate::hdr::Tonemap;
use crate::input_fx::{Cam, Fx, Painter, view_rect};
use crate::record::{Finished, Flags, GRAB_TIMEOUT, Mp4, Mp4Cfg, Stats, skip_sleep, video_type};
use crate::studio_log::CursorLog;
use crate::webcam::{self, CamFile, Webcam};
use snapling_core::config::Record;
use snapling_core::i18n::t;
use snapling_core::selection::Rect;
use snapling_core::zoom::{Camera, View};
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEX2D_ARRAY_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2DARRAY, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext1,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
};
use windows::Win32::Media::MediaFoundation::{
    IMFByteStream, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFSample, IMFVideoSampleAllocatorEx,
    MF_E_SAMPLEALLOCATOR_EMPTY, MF_SA_D3D11_BINDFLAGS, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFCreateVideoSampleAllocatorEx, MFVideoFormat_NV12,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::core::Interface;

#[derive(Clone, Copy)]
pub(crate) enum Dest<'a> {
    File(&'a Path),
    Stream(&'a IMFByteStream),
}

pub(crate) const NO_HW: &str = "no hardware encoder";
pub(crate) const NO_FRAME: &str = "no first frame";

pub(crate) enum Fail {
    /// Nothing worth keeping yet: the caller records the old way from scratch.
    Early(String),
    /// The file was under way: the caller keeps what happened.
    Late(String),
}

const FIRST_SECOND: Duration = Duration::from_secs(1);

/// Highest frame rate asked of the capture; the monitor's refresh rate caps it further.
pub const MAX_FPS: u32 = 360;

/// Windows answers these at once unless its capture service hangs, and then never.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(3);
/// A call to it still has no answer: the next one would only wait as well.
static STUCK: AtomicBool = AtomicBool::new(false);

pub(crate) const NO_ANSWER: &str = "no answer from the capture service";

/// Runs a call that waits for the capture service of Windows, but not longer than the timeout.
fn ask_service<T: Send + 'static>(
    stuck: &'static AtomicBool,
    what: &'static str,
    limit: Duration,
    call: impl FnOnce() -> windows::core::Result<T> + Send + 'static,
) -> Result<T, String> {
    if stuck.load(Ordering::Acquire) {
        return Err(format!("{what}: {NO_ANSWER}"));
    }
    wait_service(stuck, what, limit, call)
}

/// The same, asked even while another call hangs: whatever `call` holds is let go on its thread.
fn wait_service<T: Send + 'static>(
    stuck: &'static AtomicBool,
    what: &'static str,
    limit: Duration,
    call: impl FnOnce() -> windows::core::Result<T> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(call());
            stuck.store(false, Ordering::Release);
        })
        .map_err(|e| format!("{what}: {e}"))?;
    let res = rx.recv_timeout(limit).or_else(|_| {
        stuck.store(true, Ordering::Release);
        // An answer from just now has already taken the mark off, or never will.
        rx.try_recv()
            .inspect(|_| stuck.store(false, Ordering::Release))
    });
    res.map_err(|_| format!("{what}: {NO_ANSWER}"))?
        .map_err(err(what))
}

fn err(what: &'static str) -> impl FnOnce(windows::core::Error) -> String {
    move |e| format!("{what}: {e}")
}

struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    held: ID3D11Texture2D,
    held_view: ID3D11VideoProcessorInputView,
    video: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext1,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    alloc: IMFVideoSampleAllocatorEx,
    /// Part of the monitor to record, even sides.
    crop: RECT,
    dst: (u32, u32),
    have: bool,
    resized: bool,
    closed: Arc<AtomicBool>,
    views: RefCell<Vec<(usize, u32, ID3D11VideoProcessorOutputView)>>,
    painter: Option<Painter>,
    tone: Option<Tonemap>,
    note: Option<String>,
}

impl Gpu {
    #[allow(clippy::too_many_arguments)]
    fn open(
        hmon: HMONITOR,
        crop: RECT,
        dst: (u32, u32),
        cursor: bool,
        fps: u32,
        info_origin: (i32, i32),
        fx: Option<&Fx>,
        hdr_scale: Option<f32>,
    ) -> Result<Self, String> {
        if !GraphicsCaptureSession::IsSupported().map_err(err("IsSupported"))? {
            return Err("Graphics.Capture is not supported".into());
        }
        let (w, h) = (
            (crop.right - crop.left) as u32,
            (crop.bottom - crop.top) as u32,
        );
        let (mut device, mut ctx) = (None, None);
        let adapter = find_output(hmon)
            .ok()
            .and_then(|(a, _, _)| a.cast::<IDXGIAdapter>().ok());
        unsafe {
            D3D11CreateDevice(
                adapter.as_ref(),
                if adapter.is_some() {
                    D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                },
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        }
        .map_err(err("D3D11CreateDevice"))?;
        let (Some(device), Some(ctx)) = (device, ctx) else {
            return Err("D3D11CreateDevice: no device".into());
        };
        let _ = unsafe {
            device
                .cast::<ID3D11Multithread>()
                .map_err(err("ID3D11Multithread"))?
                .SetMultithreadProtected(true)
        };

        let (mut token, mut manager) = (0, None);
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }
            .map_err(err("MFCreateDXGIDeviceManager"))?;
        let manager = manager.ok_or("MFCreateDXGIDeviceManager: empty")?;
        unsafe { manager.ResetDevice(&device, token) }.map_err(err("ResetDevice"))?;

        let item: GraphicsCaptureItem = unsafe {
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(err("GraphicsCaptureItem"))?
                .CreateForMonitor(hmon)
        }
        .map_err(err("CreateForMonitor"))?;
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        item.Closed(&TypedEventHandler::<
            GraphicsCaptureItem,
            windows::core::IInspectable,
        >::new(move |_, _| {
            flag.store(true, Ordering::Relaxed);
            Ok(())
        }))
        .map_err(err("item closed"))?;
        let dxgi = device.cast::<IDXGIDevice>().map_err(err("IDXGIDevice"))?;
        let d3d = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|d| d.cast::<IDirect3DDevice>())
            .map_err(err("CreateDirect3D11DeviceFromDXGIDevice"))?;
        let size = item.Size().map_err(err("item size"))?;

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut held = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut held)) }
            .map_err(err("CreateTexture2D"))?;
        let held = held.ok_or("CreateTexture2D: empty")?;

        let (tone, note) = match hdr_scale.map(|k| Tonemap::new(&device, &held, crop, k)) {
            Some(Ok(t)) => (Some(t), None),
            Some(Err(e)) => (None, Some(format!("hdr: {e}"))),
            None => (None, None),
        };
        let format = if tone.is_some() {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, format, 2, size)
            .map_err(err("CreateFreeThreaded"))?;
        let from = pool.clone();
        let session = ask_service(&STUCK, "CreateCaptureSession", SERVICE_TIMEOUT, move || {
            from.CreateCaptureSession(&item)
        })?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(cursor);
        let _ = session.SetMinUpdateInterval(TimeSpan {
            Duration: 9_000_000 / i64::from(fps.max(1)),
        });

        let video = device
            .cast::<ID3D11VideoDevice>()
            .map_err(err("video device"))?;
        let video_ctx = ctx
            .cast::<ID3D11VideoContext1>()
            .map_err(err("video context"))?;
        let rate = DXGI_RATIONAL {
            Numerator: fps,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: w,
            InputHeight: h,
            OutputFrameRate: rate,
            OutputWidth: dst.0,
            OutputHeight: dst.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let vp_enum = unsafe { video.CreateVideoProcessorEnumerator(&content) }
            .map_err(err("CreateVideoProcessorEnumerator"))?;
        let vp = unsafe { video.CreateVideoProcessor(&vp_enum, 0) }
            .map_err(err("CreateVideoProcessor"))?;
        unsafe {
            video_ctx.VideoProcessorSetStreamColorSpace1(
                &vp,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            video_ctx.VideoProcessorSetOutputColorSpace1(
                &vp,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            video_ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        }
        let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let mut held_view = None;
        unsafe {
            video.CreateVideoProcessorInputView(&held, &vp_enum, &view_desc, Some(&mut held_view))
        }
        .map_err(err("CreateVideoProcessorInputView"))?;
        let held_view = held_view.ok_or("CreateVideoProcessorInputView: empty")?;

        let painter = fx.and_then(|f| {
            let dpi = unsafe {
                let (mut x, mut y) = (96, 96);
                let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut x, &mut y);
                x
            };
            let origin = (info_origin.0 + crop.left, info_origin.1 + crop.top);
            Painter::new(f.shared(), &device, &video, &vp_enum, &desc, origin, dpi)
                .map_err(|e| eprintln!("overlay: {e}"))
                .ok()
        });

        let alloc = unsafe {
            let mut raw = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut raw)
                .map_err(err("MFCreateVideoSampleAllocatorEx"))?;
            // SAFETY: the call above filled `raw` with an owned IMFVideoSampleAllocatorEx.
            IMFVideoSampleAllocatorEx::from_raw(raw)
        };
        (|| unsafe {
            alloc.SetDirectXManager(&manager)?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
            attrs.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
            alloc.InitializeSampleAllocatorEx(
                2,
                16,
                &attrs,
                &video_type(&MFVideoFormat_NV12, dst.0, dst.1, fps)?,
            )
        })()
        .map_err(err("sample allocator"))?;

        Ok(Self {
            device,
            ctx,
            manager,
            pool,
            session,
            size,
            held,
            held_view,
            video,
            video_ctx,
            vp_enum,
            vp,
            alloc,
            crop,
            dst,
            have: false,
            resized: false,
            closed,
            views: RefCell::new(Vec::new()),
            painter,
            tone,
            note,
        })
    }

    fn start(&self) -> Result<(), String> {
        let session = self.session.clone();
        ask_service(&STUCK, "StartCapture", SERVICE_TIMEOUT, move || {
            session.StartCapture()
        })
    }

    fn out(&self) -> (u32, u32) {
        self.dst
    }

    /// Takes the newest captured frame into `held`; whether there was one.
    fn poll(&mut self) -> Result<bool, String> {
        let mut newest = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            if let Some(old) = newest.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(frame) = newest else {
            return Ok(false);
        };
        let copied = (|| {
            let size = frame.ContentSize()?;
            if size != self.size {
                self.resized = true;
                return Ok(false);
            }
            let c = self.crop;
            if c.right > size.Width || c.bottom > size.Height {
                return Ok(false);
            }
            let tex: ID3D11Texture2D = unsafe {
                frame
                    .Surface()?
                    .cast::<IDirect3DDxgiInterfaceAccess>()?
                    .GetInterface()?
            };
            let region = D3D11_BOX {
                left: c.left as u32,
                top: c.top as u32,
                front: 0,
                right: c.right as u32,
                bottom: c.bottom as u32,
                back: 1,
            };
            match &self.tone {
                Some(t) => t.run(&self.device, &self.ctx, &tex)?,
                None => unsafe {
                    self.ctx
                        .CopySubresourceRegion(&self.held, 0, 0, 0, 0, &tex, 0, Some(&region));
                },
            }
            Ok::<_, windows::core::Error>(true)
        })();
        let _ = frame.Close();
        let fresh = copied.map_err(err("capture frame"))?;
        self.have |= fresh;
        Ok(fresh)
    }

    /// `held` as an NV12 sample in video memory; `None` while the encoder holds all of them.
    fn sample(&self, view: Option<View>) -> Result<Option<IMFSample>, String> {
        let (w, h) = self.out();
        let made = (|| unsafe {
            let sample = match self.alloc.AllocateSample() {
                Ok(s) => s,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(None),
                Err(e) => return Err(e),
            };
            let buffer = sample.GetBufferByIndex(0)?;
            let dxgi = buffer.cast::<IMFDXGIBuffer>()?;
            let mut raw = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            // SAFETY: GetResource filled `raw` with an owned ID3D11Texture2D.
            let tex = ID3D11Texture2D::from_raw(raw);
            let slice = dxgi.GetSubresourceIndex()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let view_desc = if desc.ArraySize > 1 {
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2DArray: D3D11_TEX2D_ARRAY_VPOV {
                            MipSlice: 0,
                            FirstArraySlice: slice,
                            ArraySize: 1,
                        },
                    },
                }
            } else {
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                }
            };
            let key = (tex.as_raw() as usize, slice);
            let cached = self
                .views
                .borrow()
                .iter()
                .find(|v| (v.0, v.1) == key)
                .map(|v| v.2.clone());
            let out = match cached {
                Some(v) => v,
                None => {
                    let mut out = None;
                    self.video.CreateVideoProcessorOutputView(
                        &tex,
                        &self.vp_enum,
                        &view_desc,
                        Some(&mut out),
                    )?;
                    let out = out.ok_or_else(windows::core::Error::empty)?;
                    self.views.borrow_mut().push((key.0, key.1, out.clone()));
                    out
                }
            };
            let painted = match self.painter.as_ref() {
                Some(p) => match p.apply(&self.ctx, &self.held, view) {
                    Some(true) => Some(p),
                    Some(false) => None,
                    None => return Ok(None),
                },
                None => None,
            };
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(match painted {
                    Some(p) => p.view.clone(),
                    None => self.held_view.clone(),
                })),
                ..Default::default()
            };
            if let Some(v) = view {
                let (fw, fh) = (
                    self.crop.right - self.crop.left,
                    self.crop.bottom - self.crop.top,
                );
                let src = view_rect(v, fw, fh);
                self.video_ctx
                    .VideoProcessorSetStreamSourceRect(&self.vp, 0, true, Some(&src));
            }
            let blt =
                self.video_ctx
                    .VideoProcessorBlt(&self.vp, &out, 0, std::slice::from_ref(&stream));
            // SAFETY: the clone above is released exactly once, here.
            ManuallyDrop::drop(&mut stream.pInputSurface);
            blt?;
            self.ctx.Flush();
            buffer.SetCurrentLength(w * h * 3 / 2)?;
            Ok(Some(sample))
        })();
        made.map_err(err("convert frame"))
    }

    /// The last frame for the notification: the only trip of pixels to the processor.
    fn readback(&self) -> Result<Vec<u8>, String> {
        copy_frame(&self.device, &self.ctx, &self.held).map(|(bgra, _, _)| bgra)
    }

    fn removed(&self) -> bool {
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        let (session, pool) = (self.session.clone(), self.pool.clone());
        let _ = wait_service(&STUCK, "Close", SERVICE_TIMEOUT, move || {
            session.Close()?;
            pool.Close()
        });
        let _ = unsafe { self.alloc.UninitializeSampleAllocator() };
    }
}

fn abort(mp4: Mp4, e: String) -> Fail {
    let _ = mp4.finish();
    Fail::Early(e)
}

/// Records `area` into `path` until stopped or the limit; `SNAP_REC_PATH` = `legacy` or `sw`
/// forces the old path or the software encoder, for comparing.
pub(crate) fn record(
    area: Rect,
    rec: &Record,
    dest: Dest,
    flags: &Flags,
    mix: &Mixer,
    gop: u32,
    need_hw: bool,
) -> Result<Finished, Fail> {
    let mode = std::env::var("SNAP_REC_PATH").unwrap_or_default();
    if mode == "legacy" {
        return Err(Fail::Early("SNAP_REC_PATH=legacy".into()));
    }
    let early = Fail::Early;
    let live;
    let rec = if rec.studio {
        live = Record {
            cursor: false,
            clicks: false,
            zoom: false,
            webcam: false,
            webcam_file: rec.webcam || rec.webcam_file,
            keys: snapling_core::config::KeysMode::Off,
            ..*rec
        };
        &live
    } else {
        rec
    };
    let (stop, paused) = (&flags.stop, &flags.paused);
    let wanted = RECT {
        left: area.left,
        top: area.top,
        right: area.left + area.width,
        bottom: area.top + area.height,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromRect(&wanted, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
        return Err(early("GetMonitorInfoW failed".into()));
    }
    let m = info.rcMonitor;
    if wanted.left < m.left
        || wanted.top < m.top
        || wanted.right > m.right
        || wanted.bottom > m.bottom
    {
        return Err(early("area is not on one monitor".into()));
    }
    let (w, h) = ((area.width as u32) & !1, (area.height as u32) & !1);
    if w == 0 || h == 0 {
        return Err(early("area is empty".into()));
    }
    let crop = RECT {
        left: wanted.left - m.left,
        top: wanted.top - m.top,
        right: wanted.left - m.left + w as i32,
        bottom: wanted.top - m.top + h as i32,
    };
    let hz = crate::monitors::hz_of(hmon);
    let fps = rec
        .fps
        .clamp(1, MAX_FPS)
        .min(if hz > 0 { hz } else { MAX_FPS });
    let dst = snapling_core::fmp4::out_size(w, h, rec.scale);
    let mut fx = Fx::start(rec);
    let hdr = crate::monitors::hdr_of(hmon);
    let hdr_scale =
        (rec.hdr_tonemap && hdr.on).then(|| snapling_core::hdr::sdr_scale(hdr.sdr_nits));
    let mut gpu = Gpu::open(
        hmon,
        crop,
        dst,
        rec.cursor,
        fps,
        (m.left, m.top),
        fx.as_ref(),
        hdr_scale,
    )
    .map_err(early)?;
    if gpu.painter.is_none() && crate::hide::active() {
        return Err(early("overlay unavailable, hidden programs".into()));
    }
    if gpu.painter.is_none() {
        if rec.zoom {
            if let Some(f) = &fx {
                f.zoom_only();
            }
        } else {
            fx = None;
        }
    }
    let mut cam_note = None;
    let mut side = None;
    if rec.webcam || rec.webcam_file {
        let size = if rec.webcam_file {
            webcam::LARGE
        } else {
            webcam::SMALL
        };
        match Webcam::start(&webcam::device(), size) {
            Ok(w) => {
                cam_note = w.note.as_ref().map(|n| format!("webcam: {n}"));
                let w = Arc::new(w);
                if rec.webcam {
                    if let Some(p) = gpu.painter.as_mut() {
                        p.cam = Some(Cam::new(w.clone(), rec));
                    } else {
                        cam_note = Some("webcam: overlay unavailable".into());
                    }
                }
                if rec.webcam_file
                    && let Dest::File(p) = dest
                {
                    side = Some((w, CamFile::new(p, fps, rec.quality, rec.studio)));
                }
            }
            Err(e) => cam_note = Some(format!("webcam: {e}")),
        }
    }
    let mut cam =
        (rec.zoom && fx.is_some()).then(|| Camera::new((w as f32, h as f32), rec.zoom_level));
    use snapling_core::config::Encoder;
    let hw = mode != "sw" && rec.encoder != Encoder::Software && dst.0 <= 4096 && dst.1 <= 4096;
    let need_hw = (need_hw && rec.encoder != Encoder::Software) || rec.encoder == Encoder::Hardware;
    // The studio jumps around in the video.
    let gop = if rec.studio || matches!(dest, Dest::Stream(_)) {
        fps
    } else if rec.keyframe_secs > 0 {
        fps * rec.keyframe_secs.min(10)
    } else {
        gop
    };
    let mut mp4 = Mp4::new(Mp4Cfg {
        dest,
        width: dst.0,
        height: dst.1,
        fps,
        quality: rec.quality,
        sound: !mix.is_empty(),
        split: (rec.split_audio || rec.studio) && mix.both() && matches!(dest, Dest::File(_)),
        gpu: Some((&gpu.manager, hw)),
        gop,
        bitrate: rec.video_mbps.min(200) * 1_000_000,
        audio_kbps: rec.audio_kbps,
    })
    .map_err(|e| Fail::Early(e.to_string()))?;
    let (encoder, on_card) = mp4.encoder();
    if need_hw && !on_card {
        return Err(abort(mp4, NO_HW.into()));
    }
    // The overlay has just closed: capture starts after it, so no frame shows it.
    std::thread::sleep(Duration::from_millis(150));
    if let Err(e) = gpu.start() {
        return Err(abort(mp4, e));
    }
    let waiting = Instant::now();
    while !gpu.have {
        if let Err(e) = gpu.poll() {
            return Err(abort(mp4, e));
        }
        if waiting.elapsed() > FIRST_SECOND {
            return Err(abort(mp4, NO_FRAME.into()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    mix.skip();
    let log = match dest {
        Dest::File(video) if rec.studio => {
            Some(CursorLog::start(video, (area.left, area.top), w, h))
        }
        _ => None,
    };

    let lag = crate::audio::LAG;
    let step_ns = 1_000_000_000 / u64::from(fps);
    let ticks = 10_000_000 / u64::from(fps);
    let limit = (rec.max_seconds > 0).then(|| Duration::from_secs(u64::from(rec.max_seconds)));
    let begin = Instant::now();
    let mut held = Duration::ZERO;
    let mut next = 0u64;
    let mut carry = true;
    let mut spent = Duration::ZERO;
    let mut last_ok = begin;
    let mut stopped = None;
    let mut fault = false;
    let mut stats = Stats {
        path: if on_card { "wgc+hw" } else { "wgc+sw" },
        encoder,
        ..Stats::default()
    };
    let step = Duration::from_nanos(step_ns);
    let mut stepped = begin;
    loop {
        let before = held;
        if skip_sleep(&mut stepped, &mut held, step, mix) {
            last_ok = stepped;
            if matches!(dest, Dest::File(_)) {
                crate::record::note_sleep(held - before);
            }
        }
        if stop.load(Ordering::Relaxed) || limit.is_some_and(|l| begin.elapsed() - held >= l) {
            break;
        }
        if paused.load(Ordering::Relaxed) {
            let from = Instant::now();
            if let Some(l) = &log {
                l.pause(true);
            }
            // What is still on its way belongs before the pause.
            if let Err(e) = mp4.catch_up(mix, (from - begin).saturating_sub(held), Duration::ZERO) {
                stopped = Some(e);
                fault = true;
                break;
            }
            while paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                let _ = gpu.poll();
                if let Some(f) = &fx {
                    f.clear();
                }
                mix.skip();
                std::thread::sleep(Duration::from_millis(30));
            }
            if let Some(l) = &log {
                l.pause(false);
            }
            held += from.elapsed();
            last_ok = Instant::now();
            stepped = last_ok;
            continue;
        }
        if gpu.resized {
            stopped = Some(t("изменилось разрешение экрана").to_string());
            break;
        }
        if rec.hdr_tonemap && crate::monitors::hdr_of(hmon).on != hdr.on {
            stopped = Some(t("режим HDR монитора изменился").to_string());
            break;
        }
        if gpu.closed.load(Ordering::Relaxed) {
            stopped = Some(t("захват экрана закрыт").to_string());
            break;
        }
        let due = begin + held + Duration::from_nanos(step_ns * next);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        // Most of the time goes into that wait, so most sleeps of the PC land there.
        let before = held;
        if skip_sleep(&mut stepped, &mut held, step, mix) {
            last_ok = stepped;
            if matches!(dest, Dest::File(_)) {
                crate::record::note_sleep(held - before);
            }
        }
        let active = (begin.elapsed()).saturating_sub(held);
        let n = (active.as_nanos() as u64 / step_ns).max(next);
        stats.skipped += n - next;
        let started = Instant::now();
        let failed = side.as_mut().and_then(|(w, f)| f.push(w, active).err());
        if let Some(e) = failed {
            cam_note = Some(format!("webcam file: {e}"));
            side = None;
        }
        let view = cam.as_mut().zip(fx.as_ref()).map(|(c, f)| {
            let mut p = POINT::default();
            let _ = unsafe { GetCursorPos(&mut p) };
            let at = |x: i32, y: i32| ((x - area.left) as f32, (y - area.top) as f32);
            let click = f
                .take_click()
                .map(|(x, y)| at(x, y))
                .filter(|c| c.0 >= 0.0 && c.0 < w as f32 && c.1 >= 0.0 && c.1 < h as f32);
            c.update(active.as_secs_f32(), at(p.x, p.y), click)
        });
        let made = gpu.poll().and_then(|fresh| {
            gpu.sample(view)
                .map(|s| (fresh | std::mem::take(&mut carry), s))
        });
        match made {
            Ok((fresh, Some(sample))) => {
                let wrote = mp4
                    .push_sample(
                        &sample,
                        (n * 10_000_000 / u64::from(fps)) as i64,
                        ticks as i64,
                    )
                    .map_err(|e| e.to_string())
                    .and_then(|()| mp4.catch_up(mix, active, lag));
                if let Err(e) = wrote {
                    if begin.elapsed() < FIRST_SECOND {
                        if let Some((_, f)) = side {
                            f.discard();
                        }
                        return Err(abort(mp4, e));
                    }
                    stopped = Some(e);
                    fault = true;
                    break;
                }
                if stats.written == 0 && matches!(dest, Dest::File(_)) {
                    crate::record::mark_first_frame();
                }
                stats.written += 1;
                stats.duplicated += u64::from(!fresh);
                spent += started.elapsed();
                last_ok = started;
            }
            Ok((_, None)) => {
                stats.skipped += 1;
                if last_ok.elapsed() >= GRAB_TIMEOUT {
                    stopped = Some(format!(
                        "encoder took no frames for {} s",
                        GRAB_TIMEOUT.as_secs()
                    ));
                    fault = true;
                    break;
                }
            }
            Err(e) => {
                if begin.elapsed() < FIRST_SECOND {
                    if let Some((_, f)) = side {
                        f.discard();
                    }
                    return Err(abort(mp4, e));
                }
                if gpu.removed() {
                    stopped = Some(e);
                    fault = true;
                    break;
                }
                if last_ok.elapsed() >= GRAB_TIMEOUT {
                    stopped = Some(format!("no frames for {} s: {e}", GRAB_TIMEOUT.as_secs()));
                    break;
                }
                std::thread::sleep(Duration::from_nanos(step_ns));
                continue;
            }
        }
        next = n + 1;
    }
    let studio_note = log.and_then(|l| {
        l.finish()
            .err()
            .map(|e| format!("{}: {e}", t("Курсор не записан")))
    });
    if let Some((_, f)) = side
        && let Err(e) = f.finish(begin.elapsed().saturating_sub(held))
    {
        cam_note = Some(format!("webcam file: {e}"));
    }
    if stats.written == 0 && stopped.is_none() {
        return Err(Fail::Late(crate::record::EMPTY.to_string()));
    }
    let sound = if fault {
        Ok(())
    } else {
        mp4.catch_up(mix, begin.elapsed().saturating_sub(held), Duration::ZERO)
    };
    if let Err(e) = sound.and(mp4.finish().map_err(|e| e.to_string())) {
        stopped.get_or_insert(e);
    }
    if stats.written == 0 {
        return Err(Fail::Late(
            stopped.unwrap_or_else(|| crate::record::EMPTY.to_string()),
        ));
    }
    let bgra = gpu.readback().unwrap_or_else(|e| {
        stopped.get_or_insert(e);
        vec![0; w as usize * h as usize * 4]
    });
    stats.frame_us = spent.as_micros() as u64 / stats.written;
    Ok(Finished {
        stopped,
        path: match dest {
            Dest::File(p) => p.to_path_buf(),
            Dest::Stream(_) => PathBuf::new(),
        },
        sound_errors: mix
            .errors()
            .into_iter()
            .chain(cam_note)
            .chain(studio_note)
            .chain(gpu.note.take())
            .collect(),
        last: Image {
            x: area.left,
            y: area.top,
            width: w,
            height: h,
            bgra,
        },
        seconds: begin.elapsed().saturating_sub(held).as_secs() as u32,
        stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_service_is_not_waited_for() {
        static HUNG: AtomicBool = AtomicBool::new(false);
        let ask = |ms: u64, call: fn() -> windows::core::Result<u8>| {
            ask_service(&HUNG, "x", Duration::from_millis(ms), call)
        };
        assert_eq!(ask(5000, || Ok(7)), Ok(7));
        let slow = || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(1)
        };
        assert!(ask(20, slow).is_err());
        let t = Instant::now();
        assert!(ask(5000, || Ok(7)).is_err(), "asked again while it hangs");
        assert!(t.elapsed() < Duration::from_millis(300));
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(ask(5000, || Ok(7)), Ok(7), "it answered again");
    }
}
