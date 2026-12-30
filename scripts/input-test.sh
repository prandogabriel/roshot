#!/bin/bash
# Uses the installed app the way a person does and checks what lands on the clipboard and disk.
# Moves the real mouse and clears the clipboard, so it is meant for CI. Expects a 1024x768 screen.
set -uo pipefail
cd "$(dirname "$0")/.."
out=${1:?output folder}
swiftc -O scripts/input.swift -o /tmp/input || exit 1
failed=0
check() { if [[ "$2" == "$3" ]]; then echo "ok    $1"; else echo "FAIL  $1: wanted '$3', got '$2'"; failed=1; fi; }
size() { sips -g pixelWidth -g pixelHeight "$1" 2>/dev/null | awk '/pixel/{print $2}' | paste -sd x -; }
clip() { rm -f /tmp/clip.png; osascript -e 'set f to open for access POSIX file "/tmp/clip.png" with write permission' \
  -e 'write (the clipboard as «class PNGf») to f' -e 'close access f' >/dev/null 2>&1; size /tmp/clip.png; }
# Pixels in the default annotation red.
red() { sips -s format bmp /tmp/clip.png --out /tmp/clip.bmp >/dev/null && python3 -I -c '
import struct
d = open("/tmp/clip.bmp", "rb").read()
at, bits = struct.unpack_from("<I", d, 10)[0], struct.unpack_from("<H", d, 28)[0] // 8
print(sum(1 for i in range(at, len(d) - bits, bits) if d[i+2] > 200 and d[i+1] < 110 and d[i] < 110))'; }
memory() { ps -o rss=,%cpu= -p "$(pgrep -x openshot)" | awk -v when="$1" '{printf "memory %s %.0f MB, cpu %s%%\n", when, $1/1024, $2}'; }
newest() { ls -t "$HOME/Pictures/OpenShot"/*.png 2>/dev/null | head -1; }

rm -rf /Applications/OpenShot.app
ditto dist/OpenShot.app /Applications/OpenShot.app
open /Applications/OpenShot.app
sleep 3
screencapture -x "$out/7-welcome.png"
memory "after launch"
osascript -e 'set the clipboard to "empty"'

echo "Shortcut, drag, automatic copy"
/tmp/input key:21+opt+shift wait:900 drag:85,60,400,200 wait:1200
check "area on the clipboard" "$(clip)" 315x140

# macOS 15 and later ask once more after the first capture. Click Allow.
screencapture -x "$out/7b-system-prompt.png"
/tmp/input click:511,368 wait:800

echo "Save from the preview"
/tmp/input move:130,640 wait:400 click:132,633 wait:1000
check "saved file" "$(size "$(newest)")" 315x140

echo "Escape cancels"
osascript -e 'set the clipboard to "empty"'
/tmp/input key:21+opt+shift wait:900 key:53 wait:500
screencapture -x "$out/8-cancelled.png"
check "clipboard untouched" "$(pbpaste)" empty

echo "Space switches to windows"
/tmp/input key:21+opt+shift wait:900 key:49 wait:200 move:300,300 wait:300
screencapture -x "$out/9-window-mode.png"
/tmp/input click:301,301 wait:1500
check "window on the clipboard" "$(clip)" 661x433

echo "Annotate"
/tmp/input move:130,640 wait:400 click:223,562 wait:1500 drag:400,400,560,300 wait:200 key:17 click:420,480 wait:400 \
  key:4 key:34 key:36 wait:300
screencapture -x "$out/10-annotate.png"
osascript -e 'set the clipboard to "empty"'
/tmp/input key:8+cmd wait:1000
check "annotated copy" "$(clip)" 661x433
n=$(red); check "annotations are in it ($n red pixels)" "$([[ ${n:-0} -gt 400 ]] && echo yes)" yes
cp /tmp/clip.png "$out/11-annotated.png" 2>/dev/null
/tmp/input key:13+cmd wait:800

echo "Shift locks to a square, a swipe dismisses"
/tmp/input key:21+opt+shift wait:900 hold:300,150,420,190 wait:2500
cp /tmp/hold.png "$out/13-shift.png"
check "square on the clipboard" "$(clip)" 120x120
before=$(/tmp/input count:26)
/tmp/input move:130,640 wait:500
screencapture -x "$out/14-hover.png"
/tmp/input swipe:130,640 wait:600
check "one card less after the swipe" "$(/tmp/input count:26)" "$((before - 1))"

echo "Pin, resize by a corner, Escape closes"
/tmp/input key:21+opt+shift wait:900 drag:300,60,500,160 wait:1200 move:130,640 wait:400 click:41,668 wait:600
/tmp/input drag:607,412,707,462 wait:300
screencapture -x "$out/15-pin.png"
echo "pinned: $(/tmp/input count:3), after Escape: $(/tmp/input key:53 wait:300 count:3)"

echo "Copy text"
/tmp/input key:22+opt+shift wait:900 drag:82,80,300,107 wait:3000
check "recognized text" "$(pbpaste | tail -1)" "Invoice 4821 for Acme"
screencapture -x "$out/12-end.png"
check "still running" "$(pgrep -x openshot | wc -l | tr -d ' ')" 1
memory "after the test"
osascript -e 'tell application id "io.github.prandogabriel.openshot" to quit'
exit $failed
