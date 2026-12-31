#!/bin/zsh
# Builds the signed .ipa on a Mac with Xcode signed in to the developer account.
# Usage: ./build-ios-mac.sh [app-store-connect|release-testing]
#   app-store-connect  for TestFlight (the default)
#   release-testing    Ad Hoc: for the devices registered in the account
# Archived unsigned and signed on export: signing the archive would need a development
# profile, and that a registered device. Prints the .ipa's path, then BUILD_OK.
set -e
METHOD=${1:-app-store-connect}
cd "$(dirname "$0")"
export PATH=$HOME/.cargo/bin:/opt/homebrew/bin:$PATH
[ -d node_modules ] || npm ci
npx tauri ios build --no-sign --archive-only
G=$PWD/src-tauri/gen/apple
ARCHIVE=$G/build/popup-messenger-mobile_iOS.xcarchive
APP=$ARCHIVE/Products/Applications/PopupMessenger.app
# The export takes the entitlements from here.
codesign -f -s - --entitlements $G/ShareExtension/ShareExtension.entitlements $APP/PlugIns/ShareExtension.appex
codesign -f -s - --entitlements $G/popup-messenger-mobile_iOS/popup-messenger-mobile_iOS.entitlements $APP
OUT=$G/build/$METHOD
mkdir -p $OUT
cat > $OUT/options.plist <<X
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>method</key><string>$METHOD</string><key>teamID</key><string>${APPLE_DEVELOPMENT_TEAM:-79KAJRXRUR}</string>
<key>signingStyle</key><string>automatic</string><key>manageAppVersionAndBuildNumber</key><false/></dict></plist>
X
# Homebrew's rsync breaks the export ("Copy failed").
PATH=/usr/bin:/bin:/usr/sbin:/sbin xcodebuild -exportArchive -archivePath $ARCHIVE -exportOptionsPlist $OUT/options.plist -exportPath $OUT -allowProvisioningUpdates
echo $OUT/PopupMessenger.ipa
echo BUILD_OK
