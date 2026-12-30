//! What the other programs play, with ScreenCaptureKit: it goes with a
//! screen, and can leave out the sound of the program that asks.

#![expect(unsafe_code, reason = "calls ScreenCaptureKit")]

use crate::capture::Listener;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSError, NSObject};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput,
    SCStreamOutputType,
};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

const RATE: isize = 48_000;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Its thread ends when the other side of the channel goes.
pub struct Sound {
    _on: Sender<()>,
}

pub fn sound(_: Option<&str>, to: Listener) -> Result<Sound, String> {
    let (on, over) = mpsc::channel::<()>();
    let (ready, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("hearth-sound".into())
        .spawn(move || match start(to) {
            Ok(stream) => {
                let _ = ready.send(Ok(()));
                let _ = over.recv();
                let stopped = RcBlock::new(|_: *mut NSError| {});
                // SAFETY: a stream that runs, stopped once
                unsafe { stream.stopCaptureWithCompletionHandler(Some(&stopped)) };
            }
            Err(e) => drop(ready.send(Err(e))),
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(3 * TIMEOUT) {
        Ok(r) => r.map(|()| Sound { _on: on }),
        Err(_) => Err("ScreenCaptureKit does not answer.".into()),
    }
}

type Answer<T> = mpsc::Receiver<Result<T, String>>;

fn wait<T>(answer: &Answer<T>) -> Result<T, String> {
    answer.recv_timeout(TIMEOUT).unwrap_or_else(|e| {
        Err(match e {
            RecvTimeoutError::Timeout => "ScreenCaptureKit does not answer.",
            RecvTimeoutError::Disconnected => "ScreenCaptureKit gave up.",
        }
        .into())
    })
}

fn said(e: &NSError) -> String {
    e.localizedDescription().to_string()
}

fn start(to: Listener) -> Result<Retained<SCStream>, String> {
    let (tx, content) = mpsc::channel();
    let handler = RcBlock::new(move |c: *mut SCShareableContent, e: *mut NSError| {
        // SAFETY: each is null, or an object valid during the call
        let (content, error) = unsafe { (Retained::retain(c), e.as_ref()) };
        let _ = tx.send(content.ok_or_else(|| error.map(said).unwrap_or_default()));
    });
    // SAFETY: the handler may be called from any thread
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    let content = wait(&content)?;
    // SAFETY: plain setters and getters, with values in their documented range
    let stream = unsafe {
        let display = content.displays().firstObject().ok_or("no screen")?;
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::new(),
        );
        let config = SCStreamConfiguration::new();
        config.setCapturesAudio(true);
        config.setExcludesCurrentProcessAudio(true);
        config.setSampleRate(RATE);
        config.setChannelCount(1);
        // pictures come with it, which nobody looks at: small, and few
        config.setWidth(2);
        config.setHeight(2);
        config.setMinimumFrameInterval(CMTime::new(1, 1));
        SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, None)
    };
    let output = Output::new(to);
    let queue = DispatchQueue::new("hearth-sound", None);
    let (tx, started) = mpsc::channel();
    let handler = RcBlock::new(move |e: *mut NSError| {
        // SAFETY: null, or an object valid during the call
        let error = unsafe { e.as_ref() };
        let _ = tx.send(error.map_or(Ok(()), |e| Err(said(e))));
    });
    // SAFETY: the stream keeps its output and its queue
    unsafe {
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Audio,
                Some(&queue),
            )
            .map_err(|e| said(&e))?;
        stream.startCaptureWithCompletionHandler(Some(&handler));
    }
    wait(&started)?;
    Ok(stream)
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this has no Drop
    #[unsafe(super(NSObject))]
    #[name = "HearthSoundOutput"]
    #[ivars = Mutex<Listener>]
    struct Output;

    // SAFETY: NSObject has all that it asks
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method has the signature of the protocol
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn heard(&self, _: &SCStream, buffer: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Audio
                && let Some(s) = samples(buffer)
                && let Ok(mut to) = self.ivars().lock()
            {
                to(&s);
            }
        }
    }
);

impl Output {
    fn new(to: Listener) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Mutex::new(to));
        // SAFETY: NSObject's init
        unsafe { msg_send![super(this), init] }
    }
}

/// 32-bit floats, which is all that ScreenCaptureKit gives, of one channel.
fn samples(buffer: &CMSampleBuffer) -> Option<Vec<f32>> {
    // SAFETY: the copy stays within the length of both
    unsafe {
        let data = buffer.data_buffer()?;
        let mut samples = vec![0f32; data.data_length() / size_of::<f32>()];
        let to = NonNull::new(samples.as_mut_ptr())?.cast();
        let copied = data.copy_data_bytes(0, size_of_val(&*samples), to);
        (copied == 0 && !samples.is_empty()).then_some(samples)
    }
}
