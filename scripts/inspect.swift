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
// Pitch from rising zero crossings in the loud part.
let peak = samples.map(abs).max() ?? 0
var crossings = 0, loud = 0, silent = 0
for i in stride(from: 0, to: samples.count - 480, by: 480) {
    let part = samples[i..<i + 480]
    if peak > 0.01, (part.map(abs).max() ?? 0) > peak / 2 {
        loud += 480
        for j in i..<i + 479 where samples[j] <= 0 && samples[j + 1] > 0 { crossings += 1 }
    } else { silent += 480 }
}
let pitch = loud > 0 ? Double(crossings) / (Double(loud) / 48000) : 0
print(String(format: "size=%.0fx%.0f seconds=%.1f frames=%d tracks=%d sound=%.1f peak=%.2f loud=%.1f pitch=%.0f",
             size.width, size.height, asset.duration.seconds, frames, audio.count, Double(samples.count) / 48000, peak, Double(loud) / 48000, pitch))
