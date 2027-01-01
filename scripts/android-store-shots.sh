#!/usr/bin/env bash
# The captures behind the store listing's screenshots (STORE-18) on the booted emulator, into <out>/<language>/<n>.png.
# Usage: scripts/android-store-shots.sh <out> <width>x<height> <dpi>
# store-screenshots.yml runs it once on a phone AVD and once on a tablet AVD; <width>x<height> is the `capture` of their
# `Kind::case` in xtask/src/store.rs, so that `cargo xtask store` sets it in the device pixel for pixel. The test hides
# the system bars, so nothing of the emulator's own state shows.
set -euo pipefail

out=$1
size=$2
dpi=$3

adb shell wm size "$size"
adb shell wm density "$dpi"
# No "swipe down to exit full screen" note over the first capture, and no keyboard over the ones with a text field.
adb shell settings put secure immersive_mode_confirmations confirmed
for ime in $(adb shell ime list -s | tr -d '\r'); do
  adb shell ime disable "$ime"
done

status=0
./android/gradlew -p android connectedDemoDebugAndroidTest -Pdail.abis=x86_64 -Pdail.fixture=listing \
  -Pandroid.testInstrumentationRunnerArguments.class=net.darii.dail.StoreScreenshotsTest \
  -Pandroid.testInstrumentationRunnerArguments.store=true || status=$?

mkdir -p "$out"
adb pull /data/local/tmp/store/. "$out" || true
if [ "$status" -ne 0 ]; then
  # Gradle keeps the test's own message in a report on the machine.
  adb logcat -d -s TestRunner:E StoreScreenshots:I | grep -v $'\tat ' | tail -40
  adb shell screencap -p /data/local/tmp/failed.png && adb pull /data/local/tmp/failed.png "$out/failed.png" || true
fi
adb shell ime reset
adb shell wm size reset
adb shell wm density reset
exit "$status"
