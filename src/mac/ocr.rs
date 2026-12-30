//! On-device text recognition with Vision.

use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSDictionary};
use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};

use super::util::*;

pub fn recognize(image: CFRetained<CGImage>, done: impl FnOnce(Result<String, String>) + 'static) {
    let job = Carry::new((image, done));
    DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::UserInitiated)).exec_async(
        move || {
            let (image, done) = job.take();
            let result = run(&image);
            on_main(move || done(result));
        },
    );
}

fn run(image: &CGImage) -> Result<String, String> {
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setUsesLanguageCorrection(true);
    request.setAutomaticallyDetectsLanguage(true);
    let handler = unsafe {
        VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), image, &NSDictionary::new())
    };
    let base: Retained<VNRequest> = Retained::into_super(Retained::into_super(request.clone()));
    handler
        .performRequests_error(&NSArray::from_retained_slice(&[base]))
        .map_err(|e| e.localizedDescription().to_string())?;
    let lines: Vec<String> = request
        .results()
        .into_iter()
        .flat_map(|r| r.to_vec())
        .filter_map(|o| Some(o.topCandidates(1).firstObject()?.string().to_string()))
        .collect();
    Ok(lines.join("\n"))
}
