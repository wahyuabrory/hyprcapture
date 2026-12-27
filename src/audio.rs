//! Sound capture with WASAPI: system sound, one program, or a microphone. Each track is raw 48 kHz stereo f32.
use crate::gfx::com_init;
use anyhow::{Context, Result, bail};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, implement};

pub const RATE: u32 = 48000;

fn enumerator() -> Result<IMMDeviceEnumerator> {
    com_init();
    Ok(unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? })
}
fn list(flow: EDataFlow) -> Result<Vec<(String, String)>> {
    unsafe {
        let c = enumerator()?.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut v = vec![];
        for i in 0..c.GetCount()? {
            let d = c.Item(i)?;
            let p = d.GetId()?;
            let id = p.to_string()?;
            CoTaskMemFree(Some(p.0.cast()));
            let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
            v.push((id, name));
        }
        Ok(v)
    }
}
/// (id, name) of the outputs and of the microphones.
pub fn devices() -> (Vec<(String, String)>, Vec<(String, String)>) {
    let get = |f| {
        list(f).unwrap_or_else(|e| {
            crate::log(&format!("sound devices: {e:#}"));
            vec![]
        })
    };
    (get(eRender), get(eCapture))
}

#[derive(Clone, Debug)]
pub enum Input {
    /// The sound of an output device; empty is the default device.
    Output(String),
    /// The sound of one program and its child processes.
    Program(u32),
    /// A microphone, with echo cancellation or without.
    Mic(String, bool),
}
fn format() -> WAVEFORMATEX {
    WAVEFORMATEX { wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 }
}
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(mpsc::Sender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}
fn program_client(pid: u32) -> Result<IAudioClient> {
    unsafe {
        let mut p = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
            },
        };
        // The variant borrows `p`, so its own clean-up must not run.
        let mut v = std::mem::ManuallyDrop::new(PROPVARIANT::default());
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB { cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: (&mut p as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast() };
        let (tx, rx) = mpsc::channel();
        let h: IActivateAudioInterfaceCompletionHandler = Ready(tx).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*v), &h)?;
        rx.recv_timeout(Duration::from_secs(3)).context("Windows did not open the program's sound")?;
        let mut hr = HRESULT(0);
        let mut out: Option<IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut out)?;
        hr.ok()?;
        Ok(out.context("no audio client")?.cast()?)
    }
}
fn open(i: &Input) -> Result<IAudioClient> {
    unsafe {
        const CONVERT: u32 = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let e = enumerator()?;
        let device = |id: &str, flow, role| if id.is_empty() { e.GetDefaultAudioEndpoint(flow, role) } else { e.GetDevice(&HSTRING::from(id)) };
        let (c, flags) = match i {
            Input::Output(id) => {
                let c: IAudioClient = device(id, eRender, eConsole).context("There is no sound output")?.Activate(CLSCTX_ALL, None)?;
                (c, AUDCLNT_STREAMFLAGS_LOOPBACK | CONVERT)
            }
            Input::Program(pid) => (program_client(*pid)?, AUDCLNT_STREAMFLAGS_LOOPBACK | CONVERT),
            Input::Mic(id, aec) => {
                let c: IAudioClient = device(id, eCapture, eConsole).context("There is no microphone")?.Activate(CLSCTX_ALL, None)?;
                if *aec {
                    // Windows and the driver supply the echo canceller for communication streams.
                    let p = AudioClientProperties { cbSize: size_of::<AudioClientProperties>() as u32, eCategory: AudioCategory_Communications, ..Default::default() };
                    c.cast::<IAudioClient2>()?.SetClientProperties(&p)?;
                }
                (c, CONVERT)
            }
        };
        c.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format(), None)?;
        if let Input::Mic(_, true) = i {
            match c.GetService::<IAcousticEchoCancellationControl>() {
                Ok(a) => {
                    let _ = a.SetEchoCancellationRenderEndpoint(None);
                }
                Err(_) => crate::log("this microphone has no echo cancellation control; Windows uses its default processing"),
            }
        }
        Ok(c)
    }
}
/// Time in units of 100 ns, the same clock as the sound packets.
pub fn clock() -> u64 {
    let (mut t, mut f) = (0, 0);
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (t as u128 * 10_000_000 / f.max(1) as u128) as u64
}

pub struct Track {
    pub path: PathBuf,
    /// Peak of the last packets, as f32 bits.
    #[allow(dead_code)]
    pub level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}
impl Track {
    /// Open the device now; samples before `begin` receives the start time are dropped.
    pub fn start(input: Input, path: PathBuf, paused: Arc<AtomicBool>) -> Result<(Track, mpsc::Sender<u64>)> {
        let level = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = mpsc::channel();
        let (begin, zero) = mpsc::channel();
        let (l, s, p) = (level.clone(), stop.clone(), path.clone());
        let thread = std::thread::spawn(move || {
            com_init();
            let c = match open(&input) {
                Ok(c) => {
                    let _ = ready_tx.send(Ok(()));
                    c
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return Ok(());
                }
            };
            let Ok(t0) = zero.recv() else { return Ok(()) };
            write_track(&c, &p, t0, &l, &s, &paused)
        });
        match ready.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok((Track { path, level, stop, thread: Some(thread) }, begin)),
            Ok(Err(e)) => Err(e),
            Err(_) => bail!("The sound device did not start"),
        }
    }
    pub fn finish(mut self) -> Result<PathBuf> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().map_err(|_| anyhow::anyhow!("sound thread failed"))??;
        }
        Ok(std::mem::take(&mut self.path))
    }
}
fn write_track(c: &IAudioClient, path: &std::path::Path, t0: u64, level: &AtomicU32, stop: &AtomicBool, paused: &AtomicBool) -> Result<()> {
    let mut out = BufWriter::new(std::fs::File::create(path)?);
    let mut n = 0u64;
    let mut paused_ticks = 0u64;
    let mut pause_from: Option<u64> = None;
    let fill = |out: &mut BufWriter<std::fs::File>, n: &mut u64, to: u64| -> Result<()> {
        while *n < to {
            let k = (to - *n).min(4800);
            out.write_all(&[0u8; 4800 * 8][..k as usize * 8])?;
            *n += k;
        }
        Ok(())
    };
    unsafe {
        let r: IAudioCaptureClient = c.GetService()?;
        c.Start()?;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            let is_paused = paused.load(Ordering::Relaxed);
            let now = clock();
            if is_paused {
                pause_from.get_or_insert(now);
            } else if let Some(pf) = pause_from.take() {
                paused_ticks = paused_ticks.saturating_add(now.saturating_sub(pf));
            }
            let at = |t: u64| t.saturating_sub(t0 + paused_ticks) * RATE as u64 / 10_000_000;
            let mut peak = 0f32;
            while r.GetNextPacketSize()? > 0 {
                let (mut p, mut frames, mut flags, mut when) = (std::ptr::null_mut(), 0, 0, 0u64);
                r.GetBuffer(&mut p, &mut frames, &mut flags, None, Some(&mut when))?;
                if !is_paused && (when >= t0 || when == 0) {
                    // Loopback sends nothing in silence. Put the gap back.
                    let due = if when == 0 { n } else { at(when) };
                    if due > n + RATE as u64 / 50 {
                        fill(&mut out, &mut n, due)?;
                    }
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                        let to = n + frames as u64;
                        fill(&mut out, &mut n, to)?;
                    } else {
                        let b = std::slice::from_raw_parts(p, frames as usize * 8);
                        peak = b.chunks_exact(4).fold(peak, |m, s| m.max(f32::from_le_bytes([s[0], s[1], s[2], s[3]]).abs()));
                        out.write_all(b)?;
                        n += frames as u64;
                    }
                }
                r.ReleaseBuffer(frames)?;
            }
            let old = f32::from_bits(level.load(Ordering::Relaxed));
            level.store((if is_paused { 0.0 } else { peak }).max(old * 0.86).to_bits(), Ordering::Relaxed);
        }
        c.Stop()?;
    }
    let total_paused = paused_ticks + pause_from.map_or(0, |pf| clock().saturating_sub(pf));
    let end = clock().saturating_sub(t0 + total_paused) * RATE as u64 / 10_000_000;
    fill(&mut out, &mut n, end)?;
    out.flush()?;
    Ok(())
}
