#!/bin/bash
# Records with the installed app the way a person does and checks the videos. Meant for CI, after input-test.sh.
# A virtual sound device (BlackHole) plays the part of both the speakers and the microphone.
set -uo pipefail
cd "$(dirname "$0")/.."
out=${1:?output folder}
app=$(ls -d /Applications/Roshot.app 2>/dev/null | head -1)
id=$(defaults read "$app/Contents/Info" CFBundleIdentifier)
[[ -x /tmp/input ]] || swiftc -O scripts/input.swift -o /tmp/input || exit 1
swiftc -O scripts/inspect.swift -o /tmp/inspect 2>/dev/null || exit 1
failed=0
check() { if [[ "$2" == yes ]]; then echo "ok    $1"; else echo "FAIL  $1"; failed=1; fi; }
is() { python3 -I -c 'import sys; print("yes" if eval(sys.argv[1]) else "no")' "$1"; }
newest() { ls -t "$HOME"/Pictures/*/*Recording*.mp4 2>/dev/null | head -1; }
# Describes the newest recording as shell variables.
look() { local f; f=$(newest); grep recorded /tmp/app.log | tail -1; cp "$f" "$out/$1.mp4"; line=$(/tmp/inspect "$f"); echo "      $1: $line, $(du -k "$f" | cut -f1) KB"; eval "$line"; }
count() { ls "$HOME"/Pictures/*/*Recording*.mp4 2>/dev/null | wc -l | tr -d ' '; }

python3 -I - <<'P'
import math, random, struct, wave
# Noise for the test with both sources: two copies of a tone, one a little later, partly cancel out.
for name, value in ("tone", lambda i: math.sin(2 * math.pi * 440 * i / 48000)), ("noise", lambda i: random.uniform(-1, 1)):
    w = wave.open(f"/tmp/{name}.wav", "wb"); w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000)
    w.writeframes(b"".join(struct.pack("<hh", *[int(9000 * value(i))] * 2) for i in range(48000 * 3)))
P
# Proves that the virtual device works before blaming the app.
cat > /tmp/listen.swift <<'S'
import AVFoundation
let r = try! AVAudioRecorder(url: URL(fileURLWithPath: "/tmp/listen.wav"), settings: [AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: 48000, AVNumberOfChannelsKey: 1])
r.isMeteringEnabled = true
print("recording", r.record())
var peak: Float = -160
for _ in 0..<20 { Thread.sleep(forTimeInterval: 0.1); r.updateMeters(); peak = max(peak, r.peakPower(forChannel: 0)) }
print("loopback peak", peak, "dB")
S
swiftc /tmp/listen.swift -o /tmp/listen && { afplay /tmp/tone.wav & /tmp/listen; wait; }
setup() { osascript -e "tell application id \"$id\" to quit" >/dev/null 2>&1; sleep 1; defaults write "$id" recordSystemSound -bool "$1"; defaults write "$id" recordMicrophone -bool "$2"; defaults write "$id" welcomed -bool true; open --stderr /tmp/app.log "$app"; sleep 2; }

echo "An area with the Mac's sound"
setup true false
/tmp/input key:26+opt+shift wait:1000 drag:85,60,485,360 wait:900
screencapture -x "$out/20-record-ready.png"
/tmp/input key:36 wait:1500
screencapture -x "$out/21-recording.png"
afplay /tmp/tone.wav & /tmp/input move:120,100 wait:300 move:300,200 wait:300 move:400,300 wait:3000
/tmp/input key:26+opt+shift wait:2500
screencapture -x "$out/22-recorded.png"
look area
check "size of the area" "$([[ "$size" == 400x300 ]] && echo yes)"
check "about 5 seconds" "$(is "3.5 < $seconds < 9")"
check "sound as long as the picture" "$(is "abs($seconds - $sound) < 0.2")"
check "the tone is in it" "$(is "$tracks == 1 and 2.5 < $loud < 3.5 and abs($pitch - 440) < 5")"

echo "The screen with the microphone only"
setup false true
/tmp/input key:28+opt+shift wait:900
screencapture -x "$out/23-screen-ready.png"
/tmp/input key:36 wait:2500
afplay /tmp/tone.wav
osascript -e 'tell application "System Events" to get name of first process whose frontmost is true' 2>/dev/null
/tmp/input key:28+opt+shift wait:2500
look microphone
check "size of the screen" "$([[ "$size" == 1024x768 ]] && echo yes)"
check "the microphone heard the tone" "$(is "$tracks == 1 and 2.5 < $loud < 3.5 and abs($pitch - 440) < 5")"

echo "Both sounds, with a pause that leaves out the second one"
setup true true
/tmp/input key:28+opt+shift wait:900 key:36 wait:2000
afplay /tmp/noise.wav
/tmp/input click:503,646 wait:400
screencapture -x "$out/24-paused.png"
afplay /tmp/noise.wav
/tmp/input click:503,646 wait:1500 key:28+opt+shift wait:2500
look both
check "the pause is left out" "$(is "4 < $seconds < 8.5 and abs($seconds - $sound) < 0.2")"
check "the noise is in it once" "$(is "$tracks == 1 and 2.5 < $loud < 3.6")"
heard=$(grep recorded /tmp/app.log | tail -1 | grep -oE 'peak: [0-9.]+' | awk '$2 > 0.1' | wc -l)
check "both sources delivered it" "$([[ $heard -eq 2 ]] && echo yes)"

echo "No sound, nothing moving"
setup false false
/tmp/input key:28+opt+shift wait:900 key:36 wait:4000 key:28+opt+shift wait:2500
look silent
check "no sound track" "$(is "$tracks == 0")"
check "a still screen keeps its length" "$(is "3 < $seconds < 6 and $frames > 3")"

echo "Escape leaves nothing behind"
before=$(count)
/tmp/input key:28+opt+shift wait:900 key:53 wait:500
check "no file" "$([[ $(count) == "$before" ]] && echo yes)"

echo "Quitting keeps the recording"
/tmp/input key:28+opt+shift wait:900 key:36 wait:2500
osascript -e "tell application id \"$id\" to quit"; sleep 3
check "it has quit" "$(pgrep -f "$app" >/dev/null || echo yes)"
look quit
check "one more file, and it plays" "$(is "$(count) == $before + 1 and 1 < $seconds < 6")"
exit $failed
