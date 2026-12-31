//! Sound for MP4 recordings: what the speakers play (WASAPI loopback, or the loopback of one
//! program and its children) and the microphone, each on its own thread, converted by Windows to
//! 48 kHz stereo float and mixed into one track.

use snapling_core::config::AppAudio;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, PROPERTYKEY};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    IAgileObject, IAgileObject_Impl, STGM_READ,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HSTRING, Interface, implement};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
/// Most a source may run ahead of the mix before its oldest sound is dropped.
const BACKLOG: usize = (RATE * CHANNELS / 2) as usize;

type Queue = Arc<Mutex<Heard>>;

/// The mix is taken this far behind, so a late packet still lands in its place.
pub(crate) const LAG: Duration = Duration::from_millis(150);

/// What a source gave and nobody took yet.
#[derive(Default)]
struct Heard {
    samples: VecDeque<f32>,
    /// When sound came after nothing: silence before it is owed for the rest of [`LAG`].
    since: Option<Instant>,
}

impl Heard {
    fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        if self.samples.is_empty() {
            self.since = Some(Instant::now());
        }
        self.samples.extend(samples);
        let over = self.samples.len().saturating_sub(BACKLOG);
        self.samples.drain(..over);
    }

    /// Adds the next samples to `out`, each where it was heard.
    fn add_to(&mut self, out: &mut [f32], now: Instant) {
        let mut quiet = 0;
        if let Some(since) = self.since {
            let left = LAG.saturating_sub(now.saturating_duration_since(since));
            let frames = (left.as_secs_f64() * f64::from(RATE)) as usize;
            quiet = frames * CHANNELS as usize;
            if quiet >= out.len() {
                return;
            }
            self.since = None;
        }
        let n = (out.len() - quiet).min(self.samples.len());
        for (p, v) in out[quiet..].iter_mut().zip(self.samples.drain(..n)) {
            *p += v;
        }
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.since = None;
    }
}

struct Source {
    queue: Queue,
    mic: bool,
    stop: Arc<AtomicBool>,
    /// Set while the device is gone and not yet back.
    lost: Arc<Mutex<Option<String>>>,
    thread: std::thread::JoinHandle<()>,
}

type Device = (IAudioClient, IAudioCaptureClient, String);

/// What the speakers part of the mix takes.
pub enum SystemSound {
    Off,
    All,
    /// Only this program (file name) and its child processes.
    Only(String),
    /// Everything but this program.
    Except(String),
}

type Claims = Arc<Mutex<std::collections::HashSet<u32>>>;

#[derive(Clone)]
enum Kind {
    Mic,
    Loopback,
    /// Roots taken by the sources of one mix, so each reads its own tree.
    App {
        exe: String,
        include: bool,
        claims: Claims,
    },
}

static APP_EXE: Mutex<String> = Mutex::new(String::new());
static DEVICES: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

/// Endpoint ids for speakers and microphone; empty means the Windows default.
pub fn set_devices(output: &str, input: &str) {
    if let Ok(mut g) = DEVICES.lock() {
        *g = (output.trim().to_string(), input.trim().to_string());
    }
}

static MIC_MONO: AtomicBool = AtomicBool::new(false);

pub fn set_mic_mono(on: bool) {
    MIC_MONO.store(on, Ordering::Relaxed);
}

fn downmix(s: &mut [f32]) {
    for [l, r] in s.as_chunks_mut::<2>().0 {
        let m = (*l + *r) / 2.0;
        *l = m;
        *r = m;
    }
}

/// Active endpoints as (name, id).
pub fn audio_devices(output: bool) -> Vec<(String, String)> {
    unsafe { list_devices(output) }.unwrap_or_default()
}

unsafe fn list_devices(output: bool) -> windows::core::Result<Vec<(String, String)>> {
    const NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let flow = if output { eRender } else { eCapture };
        let all = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..all.GetCount()? {
            let device = all.Item(i)?;
            let raw = device.GetId()?;
            let id = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0 as *const _));
            let name = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&NAME))
                .ok()
                .and_then(|pv| {
                    let p = PropVariantToStringAlloc(&pv).ok()?;
                    let name = p.to_string().ok();
                    CoTaskMemFree(Some(p.0 as *const _));
                    name
                })
                .unwrap_or_else(|| id.clone());
            out.push((name, id));
        }
        Ok(out)
    }
}

/// The chosen endpoint, or the Windows default when none is chosen or it is gone.
unsafe fn endpoint(
    devices: &IMMDeviceEnumerator,
    loopback: bool,
) -> windows::core::Result<IMMDevice> {
    unsafe {
        let chosen = DEVICES
            .lock()
            .map(|g| if loopback { g.0.clone() } else { g.1.clone() })
            .unwrap_or_default();
        if !chosen.is_empty() {
            match devices.GetDevice(&HSTRING::from(chosen.as_str())) {
                Ok(d) if d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE) => return Ok(d),
                _ => {
                    static LOGGED: Mutex<String> = Mutex::new(String::new());
                    if let Ok(mut l) = LOGGED.lock()
                        && *l != chosen
                    {
                        eprintln!("audio device {chosen} not found, using the default");
                        *l = chosen;
                    }
                }
            }
        }
        devices.GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)
    }
}

/// The program `[app_audio] exe` names, for `system_sound`.
pub fn set_app_exe(exe: &str) {
    if let Ok(mut g) = APP_EXE.lock() {
        *g = exe.trim().to_string();
    }
}

pub fn system_sound(on: bool, mode: AppAudio) -> SystemSound {
    let exe = APP_EXE.lock().map(|g| g.clone()).unwrap_or_default();
    match mode {
        _ if !on => SystemSound::Off,
        AppAudio::Only => SystemSound::Only(exe),
        AppAudio::Except => SystemSound::Except(exe),
        AppAudio::All => SystemSound::All,
    }
}

fn file_name(exe: &str) -> &str {
    exe.trim().rsplit(['\\', '/']).next().unwrap_or("")
}

/// Process ids named `exe` whose parent is not also named `exe`: the roots of their trees.
/// `list` is (pid, parent pid, file name).
fn roots(list: &[(u32, u32, String)], exe: &str) -> Vec<u32> {
    let exe = file_name(exe);
    let same: Vec<u32> = list
        .iter()
        .filter(|p| !exe.is_empty() && p.2.eq_ignore_ascii_case(exe))
        .map(|p| p.0)
        .collect();
    let parent = |pid: u32| list.iter().find(|p| p.0 == pid).map(|p| p.1);
    same.iter()
        .copied()
        .filter(|pid| {
            let mut up = parent(*pid);
            for _ in 0..64 {
                match up {
                    Some(a) if a == *pid => return false,
                    Some(a) if same.contains(&a) => return false,
                    Some(a) => up = parent(a),
                    None => break,
                }
            }
            true
        })
        .collect()
}

pub(crate) fn processes() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(260);
            out.push((
                e.th32ProcessID,
                e.th32ParentProcessID,
                String::from_utf16_lossy(&e.szExeFile[..len]),
            ));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// File names of programs that have a sound session on the default speakers.
pub fn audio_apps() -> Vec<String> {
    let me = unsafe { GetCurrentProcessId() };
    let Ok(pids) = (unsafe { session_pids() }) else {
        return Vec::new();
    };
    let list = processes();
    let names: std::collections::BTreeSet<String> = pids
        .into_iter()
        .filter(|pid| *pid != 0 && *pid != me)
        .filter_map(|pid| list.iter().find(|p| p.0 == pid).map(|p| p.2.clone()))
        .collect();
    names.into_iter().collect()
}

unsafe fn session_pids() -> windows::core::Result<Vec<u32>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        let mut pids = Vec::new();
        for i in 0..sessions.GetCount()? {
            if let Ok(pid) = sessions
                .GetSession(i)
                .and_then(|s| s.cast::<IAudioSessionControl2>())
                .and_then(|s| s.GetProcessId())
            {
                pids.push(pid);
            }
        }
        Ok(pids)
    }
}

pub(crate) fn windows_build() -> u32 {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
    }
    let mut v = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    unsafe { RtlGetVersion(&mut v) };
    v.dwBuildNumber
}

/// Process loopback exists from Windows 10 build 19041.
fn process_loopback_supported() -> bool {
    windows_build() >= 19041
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Handler(std::sync::mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Handler_Impl {
    fn ActivateCompleted(
        &self,
        _op: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

impl IAgileObject_Impl for Handler_Impl {}

/// Audio client of the loopback of process `pid` and its children, or of all but them.
unsafe fn activate_process(pid: u32, include: bool) -> Result<IAudioClient, String> {
    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: if include {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };
        let blob = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: (&raw mut params).cast(),
                        },
                    },
                }),
            },
        };
        let blob = std::mem::ManuallyDrop::new(blob);
        let (tx, rx) = std::sync::mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Handler(tx).into();
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*blob as *const PROPVARIANT),
            &handler,
        )
        .map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "activation timed out".to_string())?;
        let mut result = windows::core::HRESULT(0);
        let mut client = None;
        op.GetActivateResult(&mut result, &mut client)
            .map_err(|e| e.to_string())?;
        result.ok().map_err(|e| e.to_string())?;
        client
            .ok_or_else(|| "no audio client".to_string())?
            .cast::<IAudioClient>()
            .map_err(|e| e.to_string())
    }
}

/// The sound sources of one recording; dropping it stops them.
pub struct Mixer {
    sources: Vec<Source>,
}

impl Mixer {
    /// Opens the wanted sources; one that fails is left out and named in the second value.
    pub fn start(system: SystemSound, mic: bool) -> (Self, Vec<String>) {
        let mut sources = Vec::new();
        let mut failed = Vec::new();
        let mut kinds = Vec::new();
        match system {
            SystemSound::Off => {}
            SystemSound::Except(exe) if file_name(&exe).is_empty() => kinds.push(Kind::Loopback),
            SystemSound::Only(exe) if file_name(&exe).is_empty() => {
                failed.push(snapling_core::i18n::t("программа для звука не выбрана").to_string())
            }
            SystemSound::All => kinds.push(Kind::Loopback),
            SystemSound::Only(exe) => {
                // ponytail: roots running now only; a second instance started later is not picked up.
                let n = roots(&processes(), &exe).len().max(1);
                let claims = Claims::default();
                kinds.extend((0..n).map(|_| Kind::App {
                    exe: exe.clone(),
                    include: true,
                    claims: claims.clone(),
                }));
            }
            // ponytail: the API leaves out one process tree; with several roots only the first is left out.
            SystemSound::Except(exe) => kinds.push(Kind::App {
                exe,
                include: false,
                claims: Claims::default(),
            }),
        }
        if mic {
            kinds.push(Kind::Mic);
        }
        for kind in kinds {
            match Source::start(kind) {
                Ok(s) => sources.push(s),
                Err(e) => failed.push(e),
            }
        }
        (Self { sources }, failed)
    }

    /// Sources that lost their device and did not get it back.
    pub fn errors(&self) -> Vec<String> {
        self.sources
            .iter()
            .filter_map(|s| s.lost.lock().ok()?.clone())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Both a speaker source and a microphone are open.
    pub fn both(&self) -> bool {
        self.sources.iter().any(|s| s.mic) && self.sources.iter().any(|s| !s.mic)
    }

    /// Exactly `samples` interleaved samples of the mix; a quiet or late source adds silence.
    pub fn take(&self, samples: usize) -> Vec<f32> {
        self.take_split(samples).0
    }

    /// The mix, then the speakers alone, then the microphone alone.
    pub fn take_split(&self, samples: usize) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let mut out = vec![0.0f32; samples];
        let mut sys = vec![0.0f32; samples];
        let mut mic = vec![0.0f32; samples];
        for s in &self.sources {
            let Ok(mut q) = s.queue.lock() else { continue };
            q.add_to(if s.mic { &mut mic } else { &mut sys }, Instant::now());
        }
        for ((o, a), b) in out.iter_mut().zip(&mut sys).zip(&mut mic) {
            *o = (*a + *b).clamp(-1.0, 1.0);
            *a = a.clamp(-1.0, 1.0);
            *b = b.clamp(-1.0, 1.0);
        }
        (out, sys, mic)
    }

    /// Throws away what came in, while the recording is paused.
    pub fn skip(&self) {
        for s in &self.sources {
            if let Ok(mut q) = s.queue.lock() {
                q.clear();
            }
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        for s in self.sources.drain(..) {
            s.stop.store(true, Ordering::Relaxed);
            let _ = s.thread.join();
        }
    }
}

impl Source {
    fn start(kind: Kind) -> Result<Self, String> {
        let queue = Queue::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (q, flag) = (queue.clone(), stop.clone());
        let lost = Arc::new(Mutex::new(None));
        let gone = lost.clone();
        let mic = matches!(kind, Kind::Mic);
        let what = if mic {
            snapling_core::i18n::t("микрофон")
        } else {
            snapling_core::i18n::t("системный звук")
        };
        if matches!(kind, Kind::App { .. }) && !process_loopback_supported() {
            return Err(format!(
                "{what}: {}",
                snapling_core::i18n::t(
                    "звук отдельного приложения нужен Windows 10 2004 или новее"
                )
            ));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let opened = unsafe { open(&kind) };
            let waits = matches!(kind, Kind::App { .. });
            let ok = match &opened {
                Err(e) if !waits => Err(e.clone()),
                _ => Ok(()),
            };
            let _ = tx.send(ok);
            let mut device = match opened {
                Ok(d) => Some(d),
                Err(_) if waits => None,
                Err(_) => return,
            };
            loop {
                if let Some(d) = &device {
                    let ended = pump(d, &kind, &q, &flag);
                    let _ = unsafe { d.0.Stop() };
                    release(&kind, &d.2);
                    if ended {
                        break;
                    }
                }
                match reopen(&kind, &flag, &gone, what) {
                    Some(d) => {
                        device = Some(d);
                        if let Ok(mut g) = gone.lock() {
                            *g = None;
                        }
                    }
                    None => break,
                }
            }
        });
        match rx.recv() {
            Ok(Ok(())) => Ok(Self {
                queue,
                mic,
                stop,
                lost,
                thread,
            }),
            Ok(Err(e)) => Err(format!("{what}: {e}")),
            Err(_) => Err(what.to_string()),
        }
    }
}

/// Level meter of the chosen speakers and microphone; nothing is kept but the last peak.
pub struct Meter {
    sources: Vec<Result<Source, String>>,
}

impl Meter {
    pub fn start(output: &str, input: &str) -> Self {
        set_devices(output, input);
        Self {
            sources: vec![Source::start(Kind::Loopback), Source::start(Kind::Mic)],
        }
    }

    /// Peak since the last call (speakers, microphone), or why a source does not work.
    pub fn peaks(&self) -> Vec<Result<f32, String>> {
        self.sources
            .iter()
            .map(|s| {
                let s = s.as_ref().map_err(Clone::clone)?;
                if let Some(e) = s.lost.lock().ok().and_then(|g| g.clone()) {
                    return Err(e);
                }
                let mut q = s.queue.lock().map_err(|e| e.to_string())?;
                Ok(q.samples.drain(..).fold(0.0f32, |m, v| m.max(v.abs())))
            })
            .collect()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        let ok: Vec<_> = self.sources.drain(..).flatten().collect();
        for s in &ok {
            s.stop.store(true, Ordering::Relaxed);
        }
        for s in ok {
            let _ = s.thread.join();
        }
    }
}

unsafe fn default_id(loopback: bool) -> windows::core::Result<String> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let id = endpoint(&devices, loopback)?.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as *const _));
        Ok(text)
    }
}

/// The process an `App` source reads: its pid and device id. Excluding a program that is not
/// running gives `None`. An empty error means the program runs but every tree of it is taken by other sources.
fn target(exe: &str, include: bool, claims: &Claims) -> Result<(Option<u32>, String), String> {
    let found = roots(&processes(), exe);
    if !include {
        return Ok(match found.first() {
            Some(pid) => (Some(*pid), pid.to_string()),
            None => (None, String::new()),
        });
    }
    if found.is_empty() {
        return Err(format!("{exe} {}", snapling_core::i18n::t("не запущено")));
    }
    let mut taken = claims.lock().map_err(|e| e.to_string())?;
    let free = found.into_iter().find(|p| !taken.contains(p));
    free.map(|pid| {
        taken.insert(pid);
        (Some(pid), pid.to_string())
    })
    .ok_or_else(String::new)
}

fn release(kind: &Kind, id: &str) {
    if let (Kind::App { claims, .. }, Ok(pid)) = (kind, id.parse::<u32>())
        && let Ok(mut g) = claims.lock()
    {
        g.remove(&pid);
    }
}

unsafe fn open(kind: &Kind) -> Result<Device, String> {
    let mut claimed = None;
    let device = unsafe { open_any(kind, &mut claimed) };
    if let (Err(_), Some(pid)) = (&device, claimed) {
        release(kind, &pid.to_string());
    }
    device
}

unsafe fn open_any(kind: &Kind, claimed: &mut Option<u32>) -> Result<Device, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let (client, name) = match kind {
            Kind::App {
                exe,
                include,
                claims,
            } => match target(exe, *include, claims)? {
                (Some(pid), name) => {
                    *claimed = include.then_some(pid);
                    flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
                    (activate_process(pid, *include)?, name)
                }
                (None, _) => {
                    let (client, dev) = default_client_named(true, &mut flags)?;
                    (client, format!("all:{dev}"))
                }
            },
            _ => {
                let loopback = matches!(kind, Kind::Loopback);
                default_client_named(loopback, &mut flags)?
            }
        };
        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * CHANNELS * 4,
            nBlockAlign: (CHANNELS * 4) as u16,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // 200 ms of buffer, in 100 ns units.
        client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)
            .map_err(|e| e.to_string())?;
        let capture: IAudioCaptureClient = client.GetService().map_err(|e| e.to_string())?;
        client.Start().map_err(|e| e.to_string())?;
        Ok((client, capture, name))
    }
}

unsafe fn default_client_named(
    loopback: bool,
    flags: &mut u32,
) -> Result<(IAudioClient, String), String> {
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let device = endpoint(&devices, loopback).map_err(|e| e.to_string())?;
        let id = device.GetId().map_err(|e| e.to_string())?;
        let name = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as *const _));
        if loopback {
            *flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| e.to_string())?;
        Ok((client, name))
    }
}

/// Opens again after the old device or program went away: every 0.5 s (every 2 s while a program is
/// awaited); `None` once stopped.
fn reopen(
    kind: &Kind,
    stop: &AtomicBool,
    gone: &Mutex<Option<String>>,
    what: &str,
) -> Option<Device> {
    let (wait, why) = match kind {
        Kind::App { .. } => (2000, None),
        _ => (500, Some(snapling_core::i18n::t("устройство пропало"))),
    };
    if let (Some(why), Ok(mut g)) = (why, gone.lock()) {
        *g = Some(format!("{what}: {why}"));
    }
    while !stop.load(Ordering::Relaxed) {
        let mut slept = 0;
        while slept < wait && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            slept += 100;
        }
        match unsafe { open(kind) } {
            Ok(device) => return Some(device),
            Err(e) if why.is_none() => {
                if let Ok(mut g) = gone.lock() {
                    *g = (!e.is_empty()).then(|| format!("{what}: {e}"));
                }
            }
            Err(_) => {}
        }
    }
    None
}

/// Whether the source should be opened again: the default device, or the program, is not the
/// one in use.
fn changed(kind: &Kind, id: &str) -> bool {
    match kind {
        Kind::App {
            exe, include: true, ..
        } => !roots(&processes(), exe).iter().any(|p| p.to_string() == id),
        Kind::App { exe, .. } => match roots(&processes(), exe).first() {
            Some(pid) => pid.to_string() != id,
            None => unsafe { default_id(true) }.is_ok_and(|d| format!("all:{d}") != id),
        },
        _ => unsafe { default_id(matches!(kind, Kind::Loopback)) }.is_ok_and(|now| now != id),
    }
}

/// Moves packets into the queue every 10 ms; `true` when stopped, `false` when the device failed,
/// is no longer the default one or the program is gone.
fn pump(device: &Device, kind: &Kind, queue: &Queue, stop: &AtomicBool) -> bool {
    let capture = &device.1;
    let mut checked = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if checked.elapsed() >= Duration::from_secs(1) {
            checked = Instant::now();
            if changed(kind, &device.2) {
                return false;
            }
        }
        loop {
            match unsafe { capture.GetNextPacketSize() } {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => return false,
            }
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            if unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.is_err()
            {
                return false;
            }
            let len = (frames * CHANNELS) as usize;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            if let Ok(mut q) = queue.lock() {
                if silent || data.is_null() {
                    q.push(std::iter::repeat_n(0.0, len));
                } else {
                    let s = unsafe { std::slice::from_raw_parts(data as *const f32, len) };
                    if matches!(kind, Kind::Mic) && MIC_MONO.load(Ordering::Relaxed) {
                        let mut m = s.to_vec();
                        downmix(&mut m);
                        q.push(m);
                    } else {
                        q.push(s.iter().copied());
                    }
                }
            }
            let _ = unsafe { capture.ReleaseBuffer(frames) };
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, name: &str) -> (u32, u32, String) {
        (pid, parent, name.to_string())
    }

    #[test]
    fn sound_after_silence_keeps_its_place() {
        let start = Instant::now();
        let mut h = Heard {
            samples: std::iter::repeat_n(1.0, 9600).collect(),
            since: Some(start),
        };
        let per_ms = (RATE * CHANNELS / 1000) as usize;
        let mut out = vec![0.0; 100 * per_ms];
        // 40 ms after it began, 110 ms of silence are still owed.
        h.add_to(&mut out, start + Duration::from_millis(40));
        assert!(out.iter().all(|v| *v == 0.0));
        // At 120 ms: 30 ms of silence, then the sound.
        h.add_to(&mut out, start + Duration::from_millis(120));
        assert!(out[..29 * per_ms].iter().all(|v| *v == 0.0));
        assert!(out[31 * per_ms..].iter().all(|v| *v == 1.0));
        // Running: no silence in between.
        out.truncate(20 * per_ms);
        out.fill(0.0);
        h.add_to(&mut out, start + Duration::from_millis(130));
        assert!(out.iter().all(|v| *v == 1.0));
    }

    #[test]
    fn root_picking() {
        let list = [
            p(1, 0, "explorer.exe"),
            p(10, 1, "chrome.exe"),
            p(11, 10, "chrome.exe"),
            p(12, 11, "Chrome.exe"),
            p(20, 1, "chrome.exe"),
            p(30, 10, "gpu.exe"),
        ];
        assert_eq!(roots(&list, "chrome.exe"), vec![10, 20]);
        assert_eq!(roots(&list, "C:\\Apps\\CHROME.EXE"), vec![10, 20]);
        assert_eq!(roots(&list, "gpu.exe"), vec![30]);
        assert!(roots(&list, "nope.exe").is_empty());
        assert!(roots(&list, "").is_empty());
        let nested = [p(1, 0, "a.exe"), p(2, 1, "helper.exe"), p(3, 2, "a.exe")];
        assert_eq!(roots(&nested, "a.exe"), vec![1]);
        let cycle = [p(1, 2, "a.exe"), p(2, 1, "b.exe")];
        assert!(roots(&cycle, "a.exe").is_empty() || roots(&cycle, "a.exe") == vec![1]);
    }

    #[test]
    fn mono_downmix() {
        let mut s = [1.0, 0.0, -0.5, 0.5, 0.25, 0.5];
        downmix(&mut s);
        assert_eq!(s, [0.5, 0.5, 0.0, 0.0, 0.375, 0.375]);
    }

    #[test]
    fn file_names() {
        assert_eq!(file_name(" a\\b/c.exe "), "c.exe");
        assert_eq!(file_name("c.exe"), "c.exe");
    }

    /// `cargo test -p snapling-win audio_probe -- --ignored --nocapture`: opens both sources
    /// for a second and prints how much came in.
    #[test]
    #[ignore]
    fn audio_probe() {
        let (mix, failed) = Mixer::start(SystemSound::All, true);
        println!("failed: {failed:?}, sources: {}", mix.sources.len());
        std::thread::sleep(std::time::Duration::from_secs(1));
        for s in &mix.sources {
            println!("queued {}", s.queue.lock().unwrap().samples.len());
        }
    }

    /// `SNAP_APP=chrome.exe cargo test --release -p snapling-win app_audio_live -- --ignored
    /// --nocapture`: play sound in that program; takes 3 s of its sound and prints the level.
    #[test]
    #[ignore]
    fn app_audio_live() {
        let exe = std::env::var("SNAP_APP").expect("SNAP_APP=<exe>");
        println!("apps with sound: {:?}", audio_apps());
        let (mix, failed) = Mixer::start(SystemSound::Only(exe), false);
        println!("failed: {failed:?}, sources: {}", mix.sources.len());
        let (mut peak, mut count) = (0.0f32, 0usize);
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            for src in &mix.sources {
                let got: Vec<f32> = src.queue.lock().unwrap().samples.drain(..).collect();
                count += got.len();
                peak = got.iter().fold(peak, |m, v| m.max(v.abs()));
            }
        }
        println!("samples {count}, peak {peak:.4}, errors {:?}", mix.errors());
    }
}
