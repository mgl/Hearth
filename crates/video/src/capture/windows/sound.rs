//! What the programs play, with the loopback of WASAPI that takes the sound
//! of one program, or all but that of one: Windows 11, and Windows 10 since
//! version 2004.

#![expect(unsafe_code, reason = "calls WASAPI")]

use crate::capture::Listener;
use std::mem::{ManuallyDrop, size_of};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::{HRESULT, IUnknown, Interface, Ref, implement};

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// Of 32 bits: `WAVE_FORMAT_IEEE_FLOAT`, not worth the features it is behind.
const FLOAT: u16 = 3;
const FRAME_BYTES: u16 = CHANNELS * size_of::<f32>() as u16;
/// 200 ms, in units of 100 ns.
const BUFFER: i64 = 2_000_000;
/// Nothing comes while nothing plays: how often to see whether to stop.
const WAIT_MS: u32 = 100;

pub struct Sound(Arc<AtomicBool>);

impl Drop for Sound {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn text(e: windows::core::Error) -> String {
    format!("Windows does not give the sound of programs: {e}")
}

pub fn sound(of: Option<&str>, to: Listener) -> Result<Sound, String> {
    let window = of.and_then(|id| id.strip_prefix('w')?.parse::<usize>().ok());
    let (process, mode) = match window {
        Some(w) => (
            process(w).ok_or("That window is gone.")?,
            PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
        ),
        None => (
            std::process::id(),
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        ),
    };
    let params = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
        TargetProcessId: process,
        ProcessLoopbackMode: mode,
    };
    let over = Arc::new(AtomicBool::new(false));
    let sound = Sound(over.clone());
    let (ready, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("hearth-sound".into())
        .spawn(move || {
            // SAFETY: undone below, once nothing of COM is left
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(e) = capture(params, to, &over, &ready) {
                tracing::warn!("{}", text(e.clone()));
                let _ = ready.send(Err(text(e)));
            }
            if com.is_ok() {
                // SAFETY: as above
                unsafe { CoUninitialize() };
            }
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(r) => r.map(|()| sound),
        Err(_) => Err("Windows does not answer.".into()),
    }
}

fn process(window: usize) -> Option<u32> {
    let mut process = 0;
    // SAFETY: a handle of a window that is gone is refused
    unsafe { GetWindowThreadProcessId(HWND(window as _), Some(&mut process)) };
    (process != 0).then_some(process)
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn activate(process: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS) -> windows::core::Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: process,
        },
    };
    let blob = BLOB {
        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        pBlobData: (&raw mut params).cast(),
    };
    // never dropped: that would free `params`, which COM did not allocate
    let variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 { blob },
                ..Default::default()
            }),
        },
    });
    let (done, wait) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(done).into();
    let (mut result, mut client) = (HRESULT(0), None::<IUnknown>);
    // SAFETY: `params` and `variant` outlive the operation, whose end is
    // waited for, however long it takes
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &handler,
        )?;
        let _ = wait.recv();
        operation.GetActivateResult(&mut result, &mut client)?;
    }
    result.ok()?;
    client
        .ok_or_else(windows::core::Error::empty)?
        .cast::<IAudioClient>()
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours, and nobody uses it any more
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn capture(
    process: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    mut to: Listener,
    over: &AtomicBool,
    ready: &mpsc::Sender<Result<(), String>>,
) -> windows::core::Result<()> {
    let format = WAVEFORMATEX {
        wFormatTag: FLOAT,
        nChannels: CHANNELS,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * u32::from(FRAME_BYTES),
        nBlockAlign: FRAME_BYTES,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // SAFETY: closed after `client`, declared later, is gone
    let event = Event(unsafe { CreateEventW(None, false, false, None) }?);
    let client = activate(process)?;
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
    // SAFETY: `format` is only read during the call
    let from: IAudioCaptureClient = unsafe {
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None)?;
        client.SetEventHandle(event.0)?;
        let from = client.GetService()?;
        client.Start()?;
        from
    };
    let _ = ready.send(Ok(()));
    let mut mono = Vec::new();
    while !over.load(Ordering::Acquire) {
        // SAFETY: the event lives as long as this function
        unsafe { WaitForSingleObject(event.0, WAIT_MS) };
        // SAFETY: called by this thread alone
        while unsafe { from.GetNextPacketSize() }? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            // SAFETY: the buffer is ours until it is released, and holds
            // `frames` frames of the format asked for
            unsafe {
                from.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                mono.clear();
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    mono.resize(frames as usize, 0.0);
                } else {
                    let n = frames as usize * usize::from(CHANNELS);
                    let samples = slice::from_raw_parts(data.cast::<f32>(), n);
                    mono.extend(
                        samples
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|[l, r]| (l + r) / 2.0),
                    );
                }
                from.ReleaseBuffer(frames)?;
            }
            if !mono.is_empty() {
                to(&mono);
            }
        }
    }
    // SAFETY: as above
    unsafe { client.Stop() }
}
