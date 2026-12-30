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
memory() { ps -o rss=,%cpu= -p "$(pgrep -x roshot)" | awk -v when="$1" '{printf "memory %s %.0f MB, cpu %s%%\n", when, $1/1024, $2}'; }
newest() { ls -t "$HOME/Pictures/Roshot"/*.png 2>/dev/null | head -1; }

rm -rf /Applications/Roshot.app
ditto dist/Roshot.app /Applications/Roshot.app
open /Applications/Roshot.app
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

echo "Background panel"
copied() { osascript -e 'set the clipboard to "empty"'; /tmp/input key:8+cmd wait:1200; clip; }
/tmp/input clickin:143,26 wait:700 clickin:32,181 wait:600
screencapture -x "$out/10b-background.png"
framed=$(copied); cp /tmp/clip.png "$out/11b-framed.png" 2>/dev/null
check "a background makes the picture larger ($framed)" "$([[ ${framed%x*} -gt 661 && ${framed#*x} -gt 433 ]] && echo yes)" yes
/tmp/input clickin:80,487 wait:500
wider=$(copied)
screencapture -x "$out/10c-padding.png"
check "the padding slider changes it ($wider)" "$([[ "$wider" == *x* && "$wider" != "$framed" ]] && echo yes)" yes
/tmp/input key:6+cmd wait:400
check "one undo takes the slider back" "$(copied)" "$framed"
/tmp/input key:6+cmd wait:400
check "the next undo removes the background" "$(copied)" 661x433

echo "Presets, drag out, save as, zoom"
presets() { sleep 0.5; defaults read io.github.prandogabriel.roshot presets 2>/dev/null | cut -f1; }
/tmp/input clickin:116,181 wait:400 clickin:204,77 wait:900 key:4 key:34 wait:200
screencapture -x "$out/10d-preset.png"
/tmp/input key:36 wait:600
check "a preset is saved" "$(presets)" hi
/tmp/input clickin:174,77 wait:400
check "and deleted" "$(presets)" ""
/tmp/input key:6+cmd wait:400
# The test Mac shows no desktop, so the drop goes on Downloads in the Dock.
mkdir -p "$HOME/Downloads"
/tmp/input carry:512,648,926,737 wait:2000
cp /tmp/carry.png "$out/10e-carrying.png"
dropped=$(ls -t "$HOME/Downloads"/Roshot*.png | head -1)
check "the handle drops a file on a folder" "$(size "$dropped")" 661x433
[[ -n "$dropped" ]] && rm -f "$dropped"
/tmp/input clickin:400,-300 key:1+cmd+shift wait:2000
screencapture -x "$out/10f-save-as.png"
/tmp/input key:36 wait:1500
check "save as writes the file" "$(size "$(newest)")" 661x433
/tmp/input clickin:50,-23 wait:700
screencapture -x "$out/10g-zoom-menu.png"
/tmp/input key:125 key:125 key:125 key:125 key:36 wait:600
screencapture -x "$out/10h-zoomed.png"
/tmp/input key:29+cmd wait:300 clickin:674,-23 wait:900
screencapture -x "$out/10i-share.png"
/tmp/input key:53 wait:400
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
check "still running" "$(pgrep -x roshot | wc -l | tr -d ' ')" 1
memory "after the test"

id=io.github.prandogabriel.roshot
stored() { sleep 0.5; defaults read $id "$1" 2>/dev/null || echo default; }
kind() { lsappinfo info -only ApplicationType "$(lsappinfo find bundleid=$id)" | cut -d'"' -f4; }

echo "Settings"
/tmp/input clickmenu:0 wait:700
screencapture -x "$out/13-menu.png"
/tmp/input key:43+cmd wait:1200
screencapture -x "$out/14-settings-general.png"
check "in the Dock while settings are open" "$(kind)" Foreground
/tmp/input clickin:490,-166 wait:300
check "switch turns copying off" "$(stored copyAfterCapture)" 0
/tmp/input clickin:490,-166 wait:300
check "and on again" "$(stored copyAfterCapture)" 1

echo "Record a shortcut"
/tmp/input clickin:270,50 wait:1000 clickin:429,-386 wait:200 key:0+ctrl+opt wait:300
check "new shortcut is stored" "$(stored shortcut.area)" control+option+0
/tmp/input clickin:429,-386 wait:200 key:20+opt+shift wait:300
screencapture -x "$out/15-settings-refused.png"
check "a shortcut in use is refused" "$(stored shortcut.area)" control+option+0
/tmp/input key:0 wait:200 key:53 wait:300
check "a plain letter is refused" "$(stored shortcut.area)" control+option+0
/tmp/input clickin:429,-298 wait:200 key:51 wait:300
check "Delete clears" "$(stored shortcut.screen)" ""
screencapture -x "$out/16-settings-recorded.png"
/tmp/input key:13+cmd wait:800
check "out of the Dock once closed" "$(kind)" UIElement

echo "Use the new shortcut"
osascript -e 'set the clipboard to "empty"'
/tmp/input key:21+opt+shift wait:900 key:53 wait:300
/tmp/input key:0+ctrl+opt wait:900 drag:85,60,285,160 wait:1200
check "it captures" "$(clip)" 200x100
osascript -e 'set the clipboard to "empty"'
/tmp/input key:21+opt+shift wait:900 drag:85,60,285,160 wait:1200
check "the old one does not" "$(pbpaste)" empty

echo "Restore the defaults"
open /Applications/Roshot.app; sleep 1.5
/tmp/input clickin:270,50 wait:1000 clickin:460,-32 wait:300
check "area" "$(stored shortcut.area)" default
check "screen" "$(stored shortcut.screen)" default
/tmp/input key:13+cmd wait:800
osascript -e 'tell application id "io.github.prandogabriel.roshot" to quit'
sleep 1

echo "Every window in light and dark"
ROSHOT_TOUR="$out" /Applications/Roshot.app/Contents/MacOS/roshot > /tmp/tour.txt 2>&1 &
for _ in $(seq 60); do grep -q "tour ok" /tmp/tour.txt && break; sleep 1; done
cat /tmp/tour.txt
sleep 1
before=$(pgrep -x roshot)
echo "Quit and reopen from the welcome window (process $before)"
/tmp/input clickin:149,-40 wait:4000
after=$(pgrep -x roshot)
screencapture -x "$out/17-reopened.png"
check "a new process runs" "$([[ -n "$before" && -n "$after" && "$before" != "$after" ]] && echo yes)" yes
check "and has confirmed the permission" "$(stored welcomed)" 1
/tmp/input key:36 wait:800
check "Return closes it" "$(kind)" UIElement
osascript -e "tell application id \"$id\" to quit"
sleep 1

echo "Move the old Command-Shift setting over"
defaults write $id useCommandShift -bool true
open /Applications/Roshot.app; sleep 2
check "area" "$(stored shortcut.area)" shift+command+21
check "old setting is gone" "$(stored useCommandShift)" default
open /Applications/Roshot.app; sleep 1.5
/tmp/input clickin:270,50 wait:1000
screencapture -x "$out/18-settings-macos-uses-them.png"
/tmp/input clickin:460,-32 wait:300 key:13+cmd wait:800
check "defaults are back" "$(stored shortcut.area)" default
osascript -e "tell application id \"$id\" to quit"
sleep 1

echo "Without the screen permission"
tccutil reset ScreenCapture $id >/dev/null
open /Applications/Roshot.app; sleep 2
check "starts quietly" "$(kind)" UIElement
/tmp/input key:21+opt+shift wait:1500
screencapture -x "$out/19-no-permission.png"
check "a shortcut opens the welcome window" "$(kind)" Foreground
/tmp/input key:36 wait:4000
screencapture -x "$out/20-system-settings.png"
osascript -e "tell application id \"$id\" to quit"
exit $failed
