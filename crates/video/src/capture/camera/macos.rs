//! AVFoundation: a session calls back with each picture, on a queue of ours.

#![expect(unsafe_code, reason = "calls AVFoundation")]

use super::super::{Device, Format, Layout, Raw, Slot};
use super::{Mode, ranked};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceFormat,
    AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVFrameRateRange, AVMediaType, AVMediaTypeVideo,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    CVImageBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange as NV12,
};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSObject, NSString};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// How often to see whether the camera is still there.
const LOOK: Duration = Duration::from_millis(500);

/// Its thread closes the camera when the other side of the channel goes.
pub struct Capture {
    _on: Sender<()>,
}

fn said(e: Retained<NSError>) -> String {
    e.localizedDescription().to_string()
}

fn video() -> Result<&'static AVMediaType, String> {
    // SAFETY: a constant of the system
    unsafe { AVMediaTypeVideo }.ok_or_else(|| "macOS has no video".into())
}

/// macOS asks the user, the first time.
fn allowed() -> Result<(), String> {
    let video = video()?;
    // SAFETY: plain calls; the handler may be called from any thread
    let yes = unsafe {
        match AVCaptureDevice::authorizationStatusForMediaType(video) {
            AVAuthorizationStatus::Authorized => true,
            AVAuthorizationStatus::NotDetermined => {
                let (tx, rx) = mpsc::channel();
                let handler = RcBlock::new(move |yes: Bool| {
                    let _ = tx.send(yes.as_bool());
                });
                AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &handler);
                rx.recv().unwrap_or(false)
            }
            _ => false,
        }
    };
    yes.then_some(()).ok_or_else(|| {
        "Hearth may not use the camera: allow it in System Settings, Privacy & Security, Camera."
            .into()
    })
}

fn devices() -> Result<Vec<Retained<AVCaptureDevice>>, String> {
    let video = video()?;
    // the session that replaces it wants the kinds of cameras by name, and
    // those of later versions of macOS are not known to the earlier ones
    #[allow(deprecated)]
    // SAFETY: a plain call
    let all = unsafe { AVCaptureDevice::devicesWithMediaType(video) };
    Ok(all.to_vec())
}

fn id(d: &AVCaptureDevice) -> String {
    // SAFETY: a plain getter
    unsafe { d.uniqueID() }.to_string()
}

pub fn cameras() -> Result<Vec<Device>, String> {
    let named = |d: &Retained<AVCaptureDevice>| Device {
        id: id(d),
        // SAFETY: a plain getter
        name: unsafe { d.localizedName() }.to_string(),
    };
    Ok(devices()?.iter().map(named).collect())
}

pub fn camera(wanted: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Capture, String> {
    allowed()?;
    let wanted = wanted.map(str::to_owned);
    let (on, over) = mpsc::channel::<()>();
    let (ready, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("hearth-camera".into())
        .spawn(move || {
            let camera = match start(wanted.as_deref(), format, to.clone()) {
                Ok(s) => s,
                Err(e) => return drop(ready.send(Err(e))),
            };
            let _ = ready.send(Ok(()));
            while over.recv_timeout(LOOK) == Err(RecvTimeoutError::Timeout) {
                if !camera.works() {
                    to.end("The camera stopped.");
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    ready_rx.recv().map_err(|e| e.to_string())??;
    Ok(Capture { _on: on })
}

/// A camera that is on.
struct Camera {
    device: Retained<AVCaptureDevice>,
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    queue: DispatchRetained<DispatchQueue>,
    /// The output does not keep it.
    _pictures: Retained<Pictures>,
}

impl Camera {
    fn works(&self) -> bool {
        // SAFETY: plain getters
        unsafe { self.device.isConnected() && self.session.isRunning() }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: plain calls: no picture comes after them
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        }
        // the last one may be on its way
        self.queue.exec_sync(|| {});
    }
}

type Way = (Retained<AVCaptureDeviceFormat>, Retained<AVFrameRateRange>);

/// The first camera if the one wanted is not there.
fn start(wanted: Option<&str>, f: Format, to: Arc<Slot>) -> Result<Camera, String> {
    let all = devices()?;
    let is_wanted = |d: &&Retained<AVCaptureDevice>| wanted == Some(id(d).as_str());
    let device = (all.iter().find(is_wanted))
        .or(all.first())
        .ok_or("no camera")?
        .clone();
    // SAFETY: the key is a string of the system, and both kinds of strings are
    // the same objects
    let settings = unsafe {
        let key: *const CFString = kCVPixelBufferPixelFormatTypeKey;
        let kind: Retained<AnyObject> = NSNumber::new_u32(NV12).into();
        NSDictionary::from_slices(&[&*key.cast::<NSString>()], &[&*kind])
    };
    let pictures = Pictures::new(to);
    let queue = DispatchQueue::new("hearth-camera", None);
    // SAFETY: plain calls, in the order the system wants; formats and
    // rates are those that the camera gives, others would be an exception
    unsafe {
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(said)?;
        let output = AVCaptureVideoDataOutput::new();
        output.setVideoSettings(Some(&settings));
        output.setSampleBufferDelegate_queue(
            Some(ProtocolObject::from_ref(&*pictures)),
            Some(&queue),
        );
        let session = AVCaptureSession::new();
        let camera = Camera {
            device,
            session,
            output,
            queue,
            _pictures: pictures,
        };
        let (device, session, output) = (&camera.device, &camera.session, &camera.output);
        if !session.canAddInput(&input) || !session.canAddOutput(output) {
            return Err("The camera cannot be used.".into());
        }
        session.addInput(&input);
        session.addOutput(output);
        // held until the session runs: it would otherwise choose the format
        device.lockForConfiguration().map_err(said)?;
        if let Some((format, every)) = way(device, f) {
            device.setActiveFormat(&format);
            device.setActiveVideoMinFrameDuration(every);
        }
        session.startRunning();
        device.unlockForConfiguration();
        if !session.isRunning() {
            return Err("The camera did not start.".into());
        }
        Ok(camera)
    }
}

/// The best way for the camera to work, and the time from a picture to the
/// next. `None` leaves the choice to the system.
fn way(device: &AVCaptureDevice, f: Format) -> Option<(Retained<AVCaptureDeviceFormat>, CMTime)> {
    // SAFETY: plain getters
    unsafe {
        let mut ways: Vec<Way> = Vec::new();
        let mut modes = Vec::new();
        for format in device.formats() {
            let size = CMVideoFormatDescriptionGetDimensions(&format.formatDescription());
            for range in format.videoSupportedFrameRateRanges() {
                modes.push(Mode {
                    width: size.width.try_into().unwrap_or(0),
                    height: size.height.try_into().unwrap_or(0),
                    fps: range.maxFrameRate().min(f.fps.into()),
                    // all come as NV12
                    cost: 0,
                });
                ways.push((format.clone(), range));
            }
        }
        let best = *ranked(&modes, f).first()?;
        tracing::info!("camera: {:?}", modes[best]);
        let (format, range) = ways.swap_remove(best);
        let asked = f64::from(f.fps);
        let inside = range.minFrameRate() <= asked && asked <= range.maxFrameRate();
        let every = match i32::try_from(f.fps) {
            Ok(fps) if inside && fps > 0 => CMTime::new(1, fps),
            _ => range.minFrameDuration(),
        };
        Some((format, every))
    }
}

/// Where they go, and room for one whose rows are put together.
type To = Mutex<(Arc<Slot>, Vec<u8>)>;

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this has no Drop
    #[unsafe(super(NSObject))]
    #[name = "HearthCameraPictures"]
    #[ivars = To]
    struct Pictures;

    unsafe impl NSObjectProtocol for Pictures {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Pictures {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn seen(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            // SAFETY: a plain getter
            let picture = unsafe { sample.image_buffer() };
            if let (Some(p), Ok(mut to)) = (picture, self.ivars().lock()) {
                let (slot, buf) = &mut *to;
                put(&p, slot, buf);
            }
        }
    }
);

impl Pictures {
    fn new(to: Arc<Slot>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Mutex::new((to, Vec::new())));
        // SAFETY: NSObject's init
        unsafe { msg_send![super(this), init] }
    }
}

fn put(p: &CVImageBuffer, to: &Slot, buf: &mut Vec<u8>) {
    if CVPixelBufferGetPixelFormatType(p) != NV12 {
        return;
    }
    let (width, height) = (CVPixelBufferGetWidth(p), CVPixelBufferGetHeight(p));
    let only = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: a locked picture has its planes in memory, as many rows of as
    // many bytes as it says, until it is unlocked.
    let whole = unsafe {
        if CVPixelBufferLockBaseAddress(p, only) != 0 {
            return;
        }
        buf.clear();
        let whole = [0, 1].into_iter().all(|i| {
            let at = CVPixelBufferGetBaseAddressOfPlane(p, i).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRowOfPlane(p, i);
            let rows = CVPixelBufferGetHeightOfPlane(p, i);
            // the colors of two pixels are two bytes
            let row = width.next_multiple_of(i + 1);
            if at.is_null() || stride < row {
                return false;
            }
            let bytes = std::slice::from_raw_parts(at, stride * rows);
            for r in bytes.chunks_exact(stride) {
                buf.extend_from_slice(&r[..row]);
            }
            true
        });
        CVPixelBufferUnlockBaseAddress(p, only);
        whole
    };
    if whole {
        to.put_raw(Raw {
            layout: Layout::Nv12,
            data: buf,
            width: width as u32,
            height: height as u32,
            stride: width,
        });
    }
}
