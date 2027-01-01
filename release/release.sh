#!/bin/zsh
# Publishes the version in tauri.conf.json for computers: signed for macOS and for the apps'
# own update, as a release on GitHub. The relay servers take it from there.
# Usage: release/release.sh <notes file> [--draft-dir]     (--draft-dir: make it, publish nothing)
#
# On the Mac that has the keys; they are in no repository and not on GitHub:
#   ~/.config/popupmessenger/update.key      the apps accept updates signed with this only
#   "Developer ID Application" in the keychain, and ~/.config/appstoreconnect for notarizing
# Windows and Linux come from the last "build" run of this commit, which must have passed,
# and so must "live".
set -e
cd "${0:A:h:h}"
NOTES=${1:?a file with what is new}; DRY=$2
export PATH=$HOME/.cargo/bin:/opt/homebrew/bin:$PATH
V=$(node -p "require('./src-tauri/tauri.conf.json').version"); TAG=v$V; HEAD=$(git rev-parse HEAD)
[[ -z $(git status --porcelain) ]] || { echo "commit first"; exit 1; }
git fetch -q origin; git merge-base --is-ancestor $HEAD origin/main || { echo "push first"; exit 1; }
[[ -n $DRY ]] || ! gh release view $TAG >/dev/null 2>&1 || { echo "$TAG is published already"; exit 1; }
# The runs for the last commit that touched what they build.
run() { gh run list -w $1 -b main -L 20 --json databaseId,headSha,conclusion -q '.[]|[.databaseId,.headSha,.conclusion]|@tsv' | while read id sha ok; do
  git merge-base --is-ancestor $sha $HEAD 2>/dev/null || continue
  [[ -z $(git diff --name-only $sha $HEAD -- src-tauri ui relay package.json package-lock.json) ]] || break
  [[ $ok == success ]] && { echo $id; return; }; done; }
ID=$(run build); [[ -n $ID ]] || { echo "no finished build of this commit"; exit 1; }
[[ -n $(run live) ]] || { echo "\"live\" has not passed for this commit"; exit 1; }
# A new folder each time; old ones are for you to throw away.
OUT=$PWD/release/out/$V-$(date +%Y%m%d-%H%M%S); CI=$OUT-ci; mkdir -p $OUT $CI
gh run download $ID -D $CI
cp $CI/windows/**/*-setup.exe $OUT/PopupMessenger_${V}_x64-setup.exe
cp $CI/windows/**/*.msi $OUT/PopupMessenger_${V}_x64.msi
for s in linux: linux-ubuntu22.04:_ubuntu22.04; do
  cp $CI/${s%%:*}/**/*.AppImage $OUT/PopupMessenger_${V}_amd64${s#*:}.AppImage
  cp $CI/${s%%:*}/**/*.deb $OUT/popup-messenger_${V}_amd64${s#*:}.deb
done
# macOS: here, for the signature. The certificate is in a keychain of its own.
KC=$HOME/.config/appstoreconnect/developer-id; [[ ! -f $KC/release.keychain-db ]] || security unlock-keychain -p "$(<$KC/keychain.pass)" $KC/release.keychain-db
ID=$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)
[[ -n $ID ]] || { echo "no Developer ID certificate in the keychain"; exit 1; }
set -a; . ~/.config/appstoreconnect/env; set +a
export APPLE_SIGNING_IDENTITY=$ID
# Homebrew's rsync and the like stay out of Apple's tools.
src-tauri/build-macos.sh --universal
B=src-tauri/target/universal-apple-darwin/release/bundle; APP=$B/macos/PopupMessenger.app
DMG=$OUT/PopupMessenger_${V}_universal.dmg; cp $B/dmg/PopupMessenger_${V}_universal.dmg $DMG
xcrun notarytool submit $DMG --key $APPLE_API_KEY_PATH --key-id $APPLE_API_KEY --issuer $APPLE_API_ISSUER --wait
xcrun stapler staple $DMG
spctl -a -vv -t open --context context:primary-signature $DMG; spctl -a -vv $APP; xcrun stapler validate $APP
ditto -c -k --keepParent $APP $OUT/PopupMessenger_${V}_macos.zip
python3 release/manifest.py $OUT $V $NOTES windows-x64=PopupMessenger_${V}_x64-setup.exe windows-x64-msi=PopupMessenger_${V}_x64.msi \
  macos-universal=PopupMessenger_${V}_macos.zip linux-x64=PopupMessenger_${V}_amd64.AppImage linux-x64-deb=popup-messenger_${V}_amd64.deb \
  linux-x64-ubuntu22.04=PopupMessenger_${V}_amd64_ubuntu22.04.AppImage linux-x64-deb-ubuntu22.04=popup-messenger_${V}_amd64_ubuntu22.04.deb
ls -la $OUT
[[ -n $DRY ]] && { echo "in $OUT, not published"; exit 0; }
gh release create $TAG $OUT/* --target $HEAD --title "PopupMessenger $V" --notes-file $NOTES --latest
