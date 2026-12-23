#!/bin/zsh
# Builds the APK (arm64) on a Mac.  Usage: ./build-android-mac.sh [--debug]
# The release is signed with src-tauri/gen/android/keystore.properties if it exists, else
# with $PM_SIGN_KS (password $PM_SIGN_PASS), by default this Mac's Android debug key.
# Push: set GOOGLE_SERVICES_JSON to the file from the Firebase console (README.md).
# Prints the APK's path, then BUILD_OK.
set -e
export PATH=$HOME/.cargo/bin:/opt/homebrew/bin:$PATH
export ANDROID_HOME=${ANDROID_HOME:-$HOME/Library/Android/sdk}
export ANDROID_SDK_ROOT=$ANDROID_HOME
export NDK_HOME=${NDK_HOME:-$ANDROID_HOME/ndk/$(ls $ANDROID_HOME/ndk | sort -V | tail -1)}
export JAVA_HOME=${JAVA_HOME:-/Library/Java/JavaVirtualMachines/zulu-21.jdk/Contents/Home}
cd "$(dirname "$0")"
[ -d node_modules ] || npm ci
npx tauri android build --apk --target aarch64 "$@"
OUT=src-tauri/gen/android/app/build/outputs/apk/universal
if [ "$1" = "--debug" ]; then
  echo $PWD/$OUT/debug/app-universal-debug.apk
else
  VERSION=$(node -p "require('./src-tauri/tauri.conf.json').version")
  APK=$OUT/release/PopupMessenger_${VERSION}_arm64.apk
  if [ -f $OUT/release/app-universal-release.apk ]; then
    cp $OUT/release/app-universal-release.apk $APK
  else
    BT=$ANDROID_HOME/build-tools/$(ls $ANDROID_HOME/build-tools | sort -V | tail -1)
    $BT/zipalign -f -P 16 4 $OUT/release/app-universal-release-unsigned.apk $OUT/release/aligned.apk
    $BT/apksigner sign --ks "${PM_SIGN_KS:-$HOME/.android/debug.keystore}" --ks-pass "pass:${PM_SIGN_PASS:-android}" --key-pass "pass:${PM_SIGN_PASS:-android}" --out $APK $OUT/release/aligned.apk
    $BT/apksigner verify --print-certs $APK | grep -E 'DN|SHA-256'
  fi
  echo $PWD/$APK
fi
echo BUILD_OK
