// Describes a video for scripts/record-test.sh: size, seconds, frames, sound tracks, loudness and pitch of the sound.
import AVFoundation

let asset = AVURLAsset(url: URL(fileURLWithPath: CommandLine.arguments[1]))
func read(_ track: AVAssetTrack, _ settings: [String: Any]?, _ each: (CMSampleBuffer) -> Void) {
    guard let reader = try? AVAssetReader(asset: asset) else { return }
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: settings)
    reader.add(output)
    reader.startReading()
    while let b = output.copyNextSampleBuffer() { each(b) }
}
let video = asset.tracks(withMediaType: .video), audio = asset.tracks(withMediaType: .audio)
var frames = 0, size = CGSize.zero
if let v = video.first {
    size = v.naturalSize
    read(v, nil) { frames += CMSampleBufferGetNumSamples($0) }
}
var samples: [Float] = []
if let a = audio.first {
    let pcm: [String: Any] = [AVFormatIDKey: kAudioFormatLinearPCM, AVLinearPCMBitDepthKey: 32, AVLinearPCMIsFloatKey: true,
                              AVLinearPCMIsNonInterleaved: false, AVNumberOfChannelsKey: 1, AVSampleRateKey: 48000]
    read(a, pcm) { b in
        guard let block = CMSampleBufferGetDataBuffer(b) else { return }
        var part = [Float](repeating: 0, count: CMBlockBufferGetDataLength(block) / 4)
        CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: part.count * 4, destination: &part)
        samples += part
    }
}
// Pitch from the rising zero crossings between the first and the last loud moment.
let peak = samples.map(abs).max() ?? 0
let steps = peak > 0.01 ? stride(from: 0, to: samples.count - 480, by: 480).filter { i in samples[i..<i + 480].contains { abs($0) > peak / 2 } } : []
let loud = steps.count * 480
var pitch = 0.0
// The first and last tenth of a second are left out: compression rings where a tone starts and stops.
if let a = steps.first.map({ $0 + 4800 }), let b = steps.last.map({ $0 - 4800 }), b > a {
    let crossings = (a..<b).filter { samples[$0] <= 0 && samples[$0 + 1] > 0 }
    if let c = crossings.first, let d = crossings.last, d > c { pitch = 48000 * Double(crossings.count - 1) / Double(d - c) }
}
print(String(format: "size=%.0fx%.0f seconds=%.1f frames=%d tracks=%d sound=%.1f peak=%.2f loud=%.1f pitch=%.0f",
             size.width, size.height, asset.duration.seconds, frames, audio.count, Double(samples.count) / 48000, peak, Double(loud) / 48000, pitch))
