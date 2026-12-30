//! Screen recording: ScreenCaptureKit delivers pictures and the Mac's sound, AVFoundation the microphone, and
//! one hardware-encoded MP4 comes out.
//!
//! Pictures and sound arrive on `queue`. Everything they touch sits behind the lock in [`Shared`], which the
//! main thread only takes briefly.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQoS, DispatchQueue, DispatchRetained, DispatchTime, GlobalQueueIdentifier};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::*;
use objc2_avf_audio::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::kCGColorSpaceITUR_709;
use objc2_core_media::*;
use objc2_core_video::{
    CVPixelBuffer, kCVImageBufferYCbCrMatrix_ITU_R_709_2, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::{NSArray, NSDate, NSDateFormatter, NSDictionary, NSError, NSNumber, NSString, NSURL};
use objc2_screen_capture_kit::*;

use super::util::*;
use super::{capture, prefs, recbar};
use crate::model::Rect;
use crate::recording::{self, Clock, Frame, Mixer, RATE, Source};

type Settings = Retained<NSDictionary<NSString, AnyObject>>;

const FPS: i32 = 60;

pub struct Options {
    pub display: u32,
    /// In points from the bottom left of the display. None records all of it.
    pub area: Option<Rect>,
    pub system_sound: bool,
    pub microphone: bool,
}

/// Seconds on the clock that ScreenCaptureKit stamps its pictures with.
fn host_now() -> f64 {
    unsafe { CMClock::host_time_clock().time().seconds() }
}

fn time(seconds: f64) -> CMTime {
    unsafe { CMTime::with_seconds(seconds, 60_000) }
}

fn number(n: i64) -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_i64(n))))
}

fn text(s: &NSString) -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(objc2::Message::retain(s)))
}

fn settings(pairs: &[(Option<&'static NSString>, Retained<AnyObject>)]) -> Settings {
    // Keys are only missing on systems older than the ones Roshot supports.
    let (keys, values): (Vec<&NSString>, Vec<&AnyObject>) =
        pairs.iter().filter_map(|(k, v)| Some(((*k)?, &**v))).unzip();
    NSDictionary::from_slices(&keys, &values)
}

/// The file being written. Only used behind the lock.
struct Engine {
    writer: Retained<AVAssetWriter>,
    video: Retained<AVAssetWriterInput>,
    pictures: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    sound: Option<(Retained<AVAssetWriterInput>, CFRetained<CMFormatDescription>)>,
    mixer: Mixer,
    clock: Clock,
    mic_clock: Option<Retained<CMClock>>,
    /// The newest picture, and the position of the last one written.
    newest: Option<CFRetained<CVPixelBuffer>>,
    written: Option<f64>,
    finished: bool,
    heard: [Heard; 2],
    /// Loudest value written, for the same log line.
    loudest: f32,
}

/// What came in from a sound source, for the log line at the end.
#[derive(Default, Debug)]
#[allow(dead_code)] // Read through Debug.
struct Heard {
    buffers: usize,
    /// Not in a pause, but in a format that could not be read.
    unreadable: usize,
    frames: usize,
    peak: f32,
    /// Seconds between capture and arrival, for the last buffer.
    delay: f64,
}

struct Shared(Mutex<Engine>);
// SAFETY: the writer, its inputs and the buffers may be used from any thread as long as it is one at a time,
// which the lock ensures.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Engine> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Engine {
    fn new(path: &Path, size: (usize, usize), o: &Options) -> Result<Self, String> {
        let why = |e: Retained<NSError>| e.localizedDescription().to_string();
        let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
        unsafe {
            let kind = AVFileTypeMPEG4.ok_or("This Mac cannot write MP4 files")?;
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, kind).map_err(why)?;

            let codec = if recording::fits_h264(size) { AVVideoCodecTypeH264 } else { AVVideoCodecTypeHEVC };
            let bits = settings(&[
                (AVVideoAverageBitRateKey, number(recording::bit_rate(size))),
                (AVVideoExpectedSourceFrameRateKey, number(FPS as i64)),
                (AVVideoMaxKeyFrameIntervalDurationKey, number(2)),
            ]);
            let mut colors = vec![];
            for (k, v) in [
                (AVVideoColorPrimariesKey, AVVideoColorPrimaries_ITU_R_709_2),
                (AVVideoTransferFunctionKey, AVVideoTransferFunction_ITU_R_709_2),
                (AVVideoYCbCrMatrixKey, AVVideoYCbCrMatrix_ITU_R_709_2),
            ] {
                colors.extend(v.map(|v| (k, text(v))));
            }
            let look = settings(&[
                (AVVideoCodecKey, text(codec.ok_or("No video encoder")?)),
                (AVVideoWidthKey, number(size.0 as i64)),
                (AVVideoHeightKey, number(size.1 as i64)),
                (AVVideoCompressionPropertiesKey, Retained::into_super(Retained::into_super(bits))),
                (AVVideoColorPropertiesKey, Retained::into_super(Retained::into_super(settings(&colors)))),
            ]);
            let media = AVMediaTypeVideo.ok_or("No video support")?;
            if !writer.canApplyOutputSettings_forMediaType(Some(&look), media) {
                return Err("This Mac cannot encode a video of that size".into());
            }
            let video = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&look));
            video.setExpectsMediaDataInRealTime(true);
            let pictures =
                AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                    &video, None,
                );
            writer.addInput(&video);

            let sound = if o.system_sound || o.microphone {
                let aac = settings(&[
                    (AVFormatIDKey, number(kAudioFormatMPEG4AAC as i64)),
                    (AVSampleRateKey, number(RATE as i64)),
                    (AVNumberOfChannelsKey, number(2)),
                    (AVEncoderBitRateKey, number(192_000)),
                ]);
                let media = AVMediaTypeAudio.ok_or("No sound support")?;
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&aac));
                input.setExpectsMediaDataInRealTime(true);
                writer.addInput(&input);
                Some((input, mixed_format()?))
            } else {
                None
            };
            if !writer.startWriting() {
                return Err(writer.error().map_or("The video file could not be created".into(), why));
            }
            Ok(Self {
                writer,
                video,
                pictures,
                sound,
                mixer: Mixer::new(o.system_sound, o.microphone),
                clock: Clock::default(),
                mic_clock: None,
                newest: None,
                written: None,
                finished: false,
                heard: Default::default(),
                loudest: 0.0,
            })
        }
    }

    fn picture(&mut self, buffer: &CMSampleBuffer) {
        // Without a picture the message only says that nothing on screen has changed.
        let Some(image) = (unsafe { buffer.image_buffer() }) else { return };
        let t = unsafe { buffer.presentation_time_stamp().seconds() };
        if !self.clock.started() {
            self.clock.begin(t);
            unsafe { self.writer.startSessionAtSourceTime(time(0.0)) };
        }
        self.newest = Some(image);
        if let Some(at) = self.clock.at(t) {
            self.write_newest(at);
        }
    }

    fn write_newest(&mut self, at: f64) {
        let Some(image) = &self.newest else { return };
        if self.finished || unsafe { !self.video.isReadyForMoreMediaData() } {
            return;
        }
        // Every picture has to be later than the one before it.
        let at = self.written.map_or(0.0, |w| at.max(w + 0.001));
        if unsafe { self.pictures.appendPixelBuffer_withPresentationTime(image, time(at)) } {
            self.written = Some(at);
        }
    }

    fn heard(&mut self, source: Source, buffer: &CMSampleBuffer) {
        if self.finished {
            return;
        }
        let mut t = unsafe { buffer.presentation_time_stamp() };
        if source == Source::Microphone {
            // The microphone keeps its own time.
            if let Some(clock) = &self.mic_clock {
                t = unsafe { CMSyncConvertTime(t, clock.as_ref(), CMClock::host_time_clock().as_ref()) };
            }
        }
        let t = unsafe { t.seconds() };
        let log = &mut self.heard[source as usize];
        log.buffers += 1;
        log.delay = host_now() - t;
        if let Some(at) = self.clock.at(t) {
            match samples(buffer) {
                Some(sound) => {
                    log.frames += sound.len();
                    log.peak = sound.iter().flatten().fold(log.peak, |p, s| p.max(s.abs()));
                    self.mixer.add(source, (at * RATE as f64).round() as u64, &sound);
                }
                None => log.unreadable += 1,
            }
        }
        self.write_sound(false);
    }

    fn write_sound(&mut self, last: bool) {
        let Some((input, format)) = &self.sound else { return };
        // What is not written now stays in the mixer.
        if self.finished || !self.clock.started() || unsafe { !input.isReadyForMoreMediaData() } {
            return;
        }
        let now = (self.clock.length(host_now()) * RATE as f64) as u64;
        let (at, sound) = if last { self.mixer.take(now) } else { self.mixer.take_ready(now) };
        if !sound.is_empty()
            && let Some(buffer) = sound_buffer(format, at, &sound)
        {
            self.loudest = sound.iter().flatten().fold(self.loudest, |p, s| p.max(s.abs()));
            unsafe { input.appendSampleBuffer(&buffer) };
        }
    }

    /// Called a few times a second. ScreenCaptureKit sends nothing while the screen stands still, so the
    /// newest picture is repeated now and then, which also makes up for one the encoder had no room for.
    fn tick(&mut self) {
        let at = self.clock.length(host_now()) - 0.2;
        if self.written.is_none_or(|w| at - w > 0.5) && self.clock.started() {
            self.write_newest(at);
        }
        self.write_sound(false);
    }

    fn problem(&self) -> Option<String> {
        let failed = !self.finished && unsafe { self.writer.status() } == AVAssetWriterStatus::Failed;
        failed.then(|| {
            unsafe { self.writer.error() }
                .map_or("The video could not be written".into(), |e| e.localizedDescription().to_string())
        })
    }
}

/// 32-bit float stereo, as the mixer produces it.
fn mixed_format() -> Result<CFRetained<CMFormatDescription>, String> {
    let bytes = size_of::<Frame>() as u32;
    let mut description = AudioStreamBasicDescription {
        mSampleRate: RATE as f64,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagsNativeFloatPacked,
        mBytesPerPacket: bytes,
        mFramesPerPacket: 1,
        mBytesPerFrame: bytes,
        mChannelsPerFrame: 2,
        mBitsPerChannel: 32,
        mReserved: 0,
    };
    let mut out = null();
    unsafe {
        CMAudioFormatDescriptionCreate(
            None,
            NonNull::from(&mut description),
            0,
            null(),
            0,
            null(),
            None,
            NonNull::from(&mut out),
        );
        // SAFETY: the function returns an owned reference, or leaves null behind.
        NonNull::new(out.cast_mut()).map(|p| CFRetained::from_raw(p)).ok_or("No sound format".into())
    }
}

fn sound_buffer(format: &CMFormatDescription, at: u64, sound: &[Frame]) -> Option<CFRetained<CMSampleBuffer>> {
    let bytes = size_of_val(sound);
    let mut block = null_mut();
    let mut out = null_mut();
    unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            null_mut(),
            bytes,
            None,
            null(),
            0,
            bytes,
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        );
        let block = CFRetained::from_raw(NonNull::new(block)?);
        let from = NonNull::new(sound.as_ptr().cast_mut().cast::<c_void>())?;
        if CMBlockBuffer::replace_data_bytes(from, &block, 0, bytes) != 0 {
            return None;
        }
        CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            None,
            &block,
            format,
            sound.len() as _,
            CMTime::new(at as i64, RATE as i32),
            null(),
            NonNull::from(&mut out),
        );
        Some(CFRetained::from_raw(NonNull::new(out)?))
    }
}

/// The sound in a buffer as stereo. A single channel goes to both sides.
fn samples(buffer: &CMSampleBuffer) -> Option<Vec<Frame>> {
    const MOST: usize = 8;
    #[repr(C)]
    struct List {
        count: u32,
        buffers: [AudioBuffer; MOST],
    }
    let format = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&*buffer.format_description()?).as_ref()? };
    let floats = format.mFormatID == kAudioFormatLinearPCM
        && format.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && format.mBitsPerChannel == 32;
    // Both sources are asked for exactly this.
    if !floats || format.mSampleRate != RATE as f64 {
        return None;
    }
    let mut list =
        List { count: 0, buffers: [AudioBuffer { mNumberChannels: 0, mDataByteSize: 0, mData: null_mut() }; MOST] };
    let mut block = null_mut();
    // The size has to be exact: the call that fills the list refuses a larger one too.
    let mut size = 0;
    let status = unsafe {
        buffer.audio_buffer_list_with_retained_block_buffer(&mut size, null_mut(), 0, None, None, 0, null_mut())
    };
    if status != 0 || size > size_of::<List>() {
        return None;
    }
    let status = unsafe {
        buffer.audio_buffer_list_with_retained_block_buffer(
            null_mut(),
            (&raw mut list).cast(),
            size,
            None,
            None,
            0,
            &mut block,
        )
    };
    // Owns the memory that the list points into.
    let _block = NonNull::new(block).map(|b| unsafe { CFRetained::from_raw(b) });
    if status != 0 {
        return None;
    }
    // One entry per channel: its values, and how far apart they are.
    let mut channels: Vec<(&[f32], usize)> = vec![];
    for b in &list.buffers[..(list.count as usize).min(MOST)] {
        let step = b.mNumberChannels.max(1) as usize;
        if b.mData.is_null() {
            continue;
        }
        // SAFETY: the format was checked to be 32-bit floats, and `_block` keeps them alive.
        let all = unsafe { std::slice::from_raw_parts(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4) };
        channels.extend((0..step.min(all.len())).map(|c| (&all[c..], step)));
    }
    let left = *channels.first()?;
    let right = *channels.get(1).unwrap_or(&left);
    let pick = |(all, step): (&'_ [f32], usize)| all.iter().step_by(step).copied().collect::<Vec<_>>();
    Some(pick(left).into_iter().zip(pick(right)).map(|(l, r)| [l, r]).collect())
}

define_class!(
    /// Receives pictures and sound.
    #[unsafe(super(NSObject))]
    #[name = "RoshotTap"]
    #[ivars = Arc<Shared>]
    struct Tap;

    unsafe impl NSObjectProtocol for Tap {}

    unsafe impl SCStreamOutput for Tap {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _s: &SCStream, buffer: &CMSampleBuffer, kind: SCStreamOutputType) {
            let mut engine = self.ivars().lock();
            match kind {
                SCStreamOutputType::Screen => engine.picture(buffer),
                SCStreamOutputType::Audio => engine.heard(Source::System, buffer),
                _ => {}
            }
        }
    }

    unsafe impl SCStreamDelegate for Tap {
        // The display went away, or the person stopped sharing from the menu bar.
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _s: &SCStream, _e: &NSError) {
            on_main(recbar::stop);
        }
    }

    unsafe impl AVCaptureAudioDataOutputSampleBufferDelegate for Tap {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn microphone(&self, _o: &AVCaptureOutput, buffer: &CMSampleBuffer, _c: &AVCaptureConnection) {
            self.ivars().lock().heard(Source::Microphone, buffer);
        }
    }
);

impl Tap {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc().set_ivars(shared)), init] }
    }
}

fn background() -> DispatchRetained<DispatchQueue> {
    DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::UserInitiated))
}

/// Opens the default microphone. Can take a moment, so not for the main thread.
fn open_microphone(tap: &Tap, queue: &DispatchQueue) -> Result<Retained<AVCaptureSession>, String> {
    let why = |e: Retained<NSError>| e.localizedDescription().to_string();
    unsafe {
        let device = AVMediaTypeAudio.and_then(|m| AVCaptureDevice::defaultDeviceWithMediaType(m));
        let device = device.ok_or("No microphone found")?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(why)?;
        let output = AVCaptureAudioDataOutput::new();
        output.setAudioSettings(Some(&settings(&[
            (AVFormatIDKey, number(kAudioFormatLinearPCM as i64)),
            (AVSampleRateKey, number(RATE as i64)),
            (AVNumberOfChannelsKey, number(1)),
            (AVLinearPCMBitDepthKey, number(32)),
            (AVLinearPCMIsFloatKey, number(1)),
            (AVLinearPCMIsBigEndianKey, number(0)),
            (AVLinearPCMIsNonInterleaved, number(0)),
        ])));
        output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(tap)), Some(queue));
        let session = AVCaptureSession::new();
        if !session.canAddInput(&input) || !session.canAddOutput(&output) {
            return Err("The microphone is not available".into());
        }
        session.addInput(&input);
        session.addOutput(&output);
        session.startRunning();
        if !session.isRunning() {
            return Err("The microphone did not start".into());
        }
        tap.ivars().lock().mic_clock = session.synchronizationClock();
        Ok(session)
    }
}

/// A new name in the save folder. The writer refuses to replace a file, so nothing is ever overwritten.
fn new_file() -> Result<PathBuf, String> {
    let dir = prefs::save_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let format = NSDateFormatter::new();
    format.setDateFormat(Some(&ns("yyyy-MM-dd 'at' HH.mm.ss")));
    let name = format!("Roshot Recording {}", format.stringFromDate(&NSDate::now()));
    let first = dir.join(format!("{name}.mp4"));
    let more = (2..).map(|n| dir.join(format!("{name} {n}.mp4")));
    Ok(std::iter::once(first).chain(more).find(|p| !p.exists()).unwrap_or_default())
}

pub struct Recording {
    stream: Retained<SCStream>,
    microphone: Option<Retained<AVCaptureSession>>,
    /// The stream and the microphone do not keep their receiver alive.
    tap: Retained<Tap>,
    shared: Arc<Shared>,
    queue: DispatchRetained<DispatchQueue>,
    path: PathBuf,
}

/// Starts recording. `done` runs on the main thread once pictures are on their way.
pub fn start(o: Options, done: impl FnOnce(Result<Recording, String>) + 'static) {
    capture::content(move |content| {
        let ready = content.and_then(|c| prepare(&c, &o));
        let mut r = match ready {
            Ok(r) => r,
            Err(e) => return done(Err(e)),
        };
        if !o.microphone {
            return r.run(done);
        }
        // The microphone goes first, so that the start of what is said is not lost.
        let queue = r.queue.clone();
        let job = Carry::new((r.tap.clone(), queue, move |mic: Result<_, String>| {
            match mic {
                Ok(m) => r.microphone = Some(m),
                Err(e) => super::hud::toast(&format!("Recording without the microphone. {e}")),
            }
            r.run(done);
        }));
        background().exec_async(move || {
            let (tap, queue, next) = job.take();
            let both = Carry::new((open_microphone(&tap, &queue), next, tap));
            on_main(move || {
                let (mic, next, _tap) = both.take();
                next(mic)
            });
        });
    });
}

fn prepare(content: &SCShareableContent, o: &Options) -> Result<Recording, String> {
    let why = |e: Retained<NSError>| e.localizedDescription().to_string();
    let me = std::process::id() as i32;
    unsafe {
        let display = content.displays().iter().find(|d| d.displayID() == o.display);
        let display = display.ok_or("That display is no longer connected")?;
        // Leaves out our own controls and messages, including ones that appear later.
        let ours: Vec<_> = content.applications().iter().filter(|a| a.processID() == me).collect();
        let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::from_retained_slice(&ours),
            &NSArray::new(),
        );
        let frame = display.frame().size;
        let framing = recording::framing(o.area, frame.width, frame.height, filter.pointPixelScale() as f64);

        let config = SCStreamConfiguration::new();
        config.setSourceRect(cg(framing.source));
        config.setWidth(framing.size.0);
        config.setHeight(framing.size.1);
        config.setMinimumFrameInterval(CMTime::new(1, FPS));
        config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        config.setColorSpaceName(kCGColorSpaceITUR_709);
        config.setColorMatrix(kCVImageBufferYCbCrMatrix_ITU_R_709_2);
        config.setQueueDepth(8);
        config.setShowsCursor(true);
        config.setCapturesAudio(o.system_sound);
        config.setSampleRate(RATE as _);
        config.setChannelCount(2);
        config.setExcludesCurrentProcessAudio(true);

        let path = new_file()?;
        let shared = Arc::new(Shared(Mutex::new(Engine::new(&path, framing.size, o)?)));
        let tap = Tap::new(shared.clone());
        let queue = DispatchQueue::new("roshot.record", None);
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            Some(ProtocolObject::from_ref(&*tap)),
        );
        let r = Recording { stream, microphone: None, tap, shared, queue, path };
        let mut kinds = vec![SCStreamOutputType::Screen];
        if o.system_sound {
            kinds.push(SCStreamOutputType::Audio);
        }
        for kind in kinds {
            let to = ProtocolObject::from_ref(&*r.tap);
            if let Err(e) = r.stream.addStreamOutput_type_sampleHandlerQueue_error(to, kind, Some(&r.queue)) {
                r.shared.lock().writer.cancelWriting();
                return Err(why(e));
            }
        }
        Ok(r)
    }
}

impl Recording {
    fn run(self, done: impl FnOnce(Result<Recording, String>) + 'static) {
        let stream = self.stream.clone();
        let both = Cell::new(Some(Carry::new((self, done))));
        let block = RcBlock::new(move |e: *mut NSError| {
            let Some(both) = both.take() else { return };
            let error = (!e.is_null()).then(|| capture::message(e));
            on_main(move || {
                let (r, done) = both.take();
                match error {
                    None => done(Ok(r)),
                    Some(e) => {
                        r.discard();
                        done(Err(e));
                    }
                }
            });
        });
        unsafe { stream.startCaptureWithCompletionHandler(Some(&block)) };
    }

    pub fn length(&self) -> f64 {
        self.shared.lock().clock.length(host_now())
    }

    pub fn pause(&self) {
        self.shared.lock().clock.pause(host_now());
    }

    pub fn resume(&self) {
        let now = host_now();
        let mut engine = self.shared.lock();
        engine.clock.resume(now);
        // The screen may have changed during the pause and stand still now.
        let at = engine.clock.length(now);
        engine.write_newest(at);
    }

    /// Keeps the file going. Returns what went wrong if it can no longer be written.
    pub fn tick(&self) -> Option<String> {
        let mut engine = self.shared.lock();
        engine.tick();
        engine.problem()
    }

    fn close_sources(&mut self) {
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
        if let Some(m) = self.microphone.take() {
            // Waits for the device, so not on the main thread, nor on the queue that it delivers to.
            let m = Carry::new(m);
            background().exec_async(move || unsafe { m.take().stopRunning() });
        }
    }

    pub fn discard(mut self) {
        {
            let mut engine = self.shared.lock();
            engine.finished = true;
            unsafe { engine.writer.cancelWriting() };
        }
        self.close_sources();
        let _ = std::fs::remove_file(&self.path);
        // Messages may still be on their way to the tap.
        after(1000, move || drop(self));
    }

    /// Ends the recording and finishes the file.
    pub fn stop(mut self, done: impl FnOnce(Result<PathBuf, String>) + 'static) {
        self.pause();
        self.close_sources();
        let queue = self.queue.clone();
        let job = Carry::new((self, done));
        // Sound from just before the end is still on its way.
        let when = DispatchTime::try_from(Duration::from_millis(200)).expect("short delay");
        let _ = queue.after(when, move || {
            let (r, done) = job.take();
            finish(r, done);
        });
    }
}

fn finish(r: Recording, done: impl FnOnce(Result<PathBuf, String>) + 'static) {
    let writer = {
        let mut engine = r.shared.lock();
        let end = engine.clock.length(host_now());
        if engine.written.is_none() || engine.problem().is_some() {
            let e = engine.problem().unwrap_or("Nothing was recorded".into());
            engine.finished = true;
            if engine.written.is_none() {
                unsafe { engine.writer.cancelWriting() };
                let _ = std::fs::remove_file(&r.path);
            }
            drop(engine);
            let job = Carry::new((r, done));
            return on_main(move || {
                let (_r, done) = job.take();
                done(Err(e));
            });
        }
        // The encoder normally has room at once. Give up after a second instead of hanging.
        for _ in 0..100 {
            let sound = engine.sound.as_ref().is_none_or(|(s, _)| unsafe { s.isReadyForMoreMediaData() });
            if sound && unsafe { engine.video.isReadyForMoreMediaData() } {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        engine.write_sound(true);
        let [system, microphone] = &engine.heard;
        eprintln!(
            "recorded {end:.1} s, wrote sound up to {:.2}, system {system:?}, microphone {microphone:?}",
            engine.loudest
        );
        // Holds the final picture until the end.
        engine.write_newest(end - 1.0 / FPS as f64);
        let end = end.max(engine.written.unwrap_or_default() + 0.01);
        engine.finished = true;
        unsafe {
            engine.video.markAsFinished();
            if let Some((s, _)) = &engine.sound {
                s.markAsFinished();
            }
            engine.writer.endSessionAtSourceTime(time(end));
        }
        engine.writer.clone()
    };
    let job = Cell::new(Some(Carry::new((r, done))));
    let block = RcBlock::new(move || {
        let Some(job) = job.take() else { return };
        on_main(move || {
            let (r, done) = job.take();
            let error = {
                let engine = r.shared.lock();
                let ok = unsafe { engine.writer.status() } == AVAssetWriterStatus::Completed;
                (!ok).then(|| {
                    unsafe { engine.writer.error() }
                        .map_or("The video could not be finished".into(), |e| e.localizedDescription().to_string())
                })
            };
            done(error.map_or(Ok(r.path.clone()), Err));
        });
    });
    unsafe { writer.finishWritingWithCompletionHandler(&block) };
}
