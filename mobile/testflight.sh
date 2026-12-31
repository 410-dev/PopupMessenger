#!/bin/zsh
# TestFlight builds stop working after 90 days. This uploads new versions, and uploads the
# last one again, with a new build number only, when it is 60 days old.
#
#   ./testflight.sh release    builds what is checked out and uploads it
#   ./testflight.sh renew      uploads the last one again if it is due (--force: now)
#   ./testflight.sh status
#   ./testflight.sh install    has this Mac run `renew` every day (LaunchAgent)
#   --dry-run                  everything but the upload
#
# Everything it needs later is kept in $HOME_DIR, away from this repository: a copy of
# this script, the archive last uploaded and when that was. There also `auth`, with the
# App Store Connect API key (Users and Access > Integrations; role App Manager):
#   KEY_ID=…  ISSUER_ID=…  KEY_PATH=/…/AuthKey_….p8
# Without it, the account Xcode is signed in with.
set -euo pipefail
export PATH=/usr/bin:/bin:/usr/sbin:/sbin # Homebrew's rsync breaks the export
HOME_DIR=${PM_TESTFLIGHT_HOME:-$HOME/Library/Application Support/PopupMessenger TestFlight}
TEAM=79KAJRXRUR
LABEL=com.popupmessenger.testflight
DUE_DAYS=60
ARCHIVE=$HOME_DIR/last.xcarchive
SELF=${0:A}
cmd=${1:-status}; DRY=; FORCE=
for a in "${@:2}"; do case $a in --dry-run) DRY=1 ;; --force) FORCE=1 ;; *) echo "? $a" >&2; exit 2 ;; esac; done
mkdir -p "$HOME_DIR"; chmod 700 "$HOME_DIR"
say() { echo "$(date '+%F %T') $*"; }
tell() { osascript -e 'on run a' -e 'display notification (item 1 of a) with title "PopupMessenger TestFlight"' -e 'end run' "$1" >/dev/null 2>&1 || true; }
age() { [[ -f $HOME_DIR/uploaded ]] && echo $(( ($(date +%s) - $(<"$HOME_DIR/uploaded")) / 86400 )) || echo -1; }

# Gives the archive $1 a new build number and uploads it.
upload() {
  local a=$1 app=$1/Products/Applications/PopupMessenger.app out p
  local number=$(date -u +%Y%m%d).$((10#$(date -u +%H%M))) # grows, also from version to version
  out=$(mktemp -d "$HOME_DIR/work.XXXXXX")
  for p in "$app/Info.plist" "$app/PlugIns/ShareExtension.appex/Info.plist"; do /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $number" "$p"; done
  /usr/libexec/PlistBuddy -c "Set :ApplicationProperties:CFBundleVersion $number" "$a/Info.plist"
  # The export takes the entitlements from the signature.
  codesign -f -s - --entitlements "$a/entitlements/share" "$app/PlugIns/ShareExtension.appex" 2>/dev/null
  codesign -f -s - --entitlements "$a/entitlements/app" "$app" 2>/dev/null
  cat > "$out/options.plist" <<X
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>method</key><string>app-store-connect</string><key>destination</key><string>${${DRY:+export}:-upload}</string>
<key>teamID</key><string>$TEAM</string><key>signingStyle</key><string>automatic</string><key>manageAppVersionAndBuildNumber</key><false/></dict></plist>
X
  local auth=()
  if [[ -f $HOME_DIR/auth ]]; then
    local KEY_ID ISSUER_ID KEY_PATH; source "$HOME_DIR/auth"
    auth=(-authenticationKeyID "$KEY_ID" -authenticationKeyIssuerID "$ISSUER_ID" -authenticationKeyPath "$KEY_PATH")
  fi
  say "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Info.plist") ($number) ${DRY:+dry run}"
  if ! xcodebuild -exportArchive -archivePath "$a" -exportOptionsPlist "$out/options.plist" -exportPath "$out/out" -allowProvisioningUpdates $auth > "$HOME_DIR/last.log" 2>&1; then
    grep -E 'error' "$HOME_DIR/last.log" | sort -u | tail -5
    rm -rf "$out"
    return 1
  fi
  if [[ -n $DRY ]]; then ls -l "$out/out/"*.ipa; codesign --verify "$app"; else date +%s > "$HOME_DIR/uploaded"; echo "$number" > "$HOME_DIR/number"; fi
  rm -rf "$out"
}

case $cmd in
release)
  repo=${SELF:h}; g=$repo/src-tauri/gen/apple; new=$HOME_DIR/new.xcarchive
  (cd "$repo"; PATH=$HOME/.cargo/bin:/opt/homebrew/bin:$PATH; [[ -d node_modules ]] || npm ci; npx tauri ios build --no-sign --archive-only)
  rm -rf "$new"; ditto "$g/build/popup-messenger-mobile_iOS.xcarchive" "$new"
  mkdir "$new/entitlements"
  cp "$g/ShareExtension/ShareExtension.entitlements" "$new/entitlements/share"
  cp "$g/popup-messenger-mobile_iOS/popup-messenger-mobile_iOS.entitlements" "$new/entitlements/app"
  upload "$new"
  # Only what was uploaded takes the place of the last one.
  if [[ -z $DRY ]]; then rm -rf "$ARCHIVE"; mv "$new" "$ARCHIVE"; say uploaded; fi
  ;;
renew)
  days=$(age)
  [[ -d $ARCHIVE ]] || { say "nothing uploaded yet"; exit 0; }
  if [[ -z $FORCE ]] && (( days >= 0 && days < DUE_DAYS )); then say "$days days old, nothing to do"; exit 0; fi
  if upload "$ARCHIVE"; then say "renewed"; [[ -n $DRY ]] || tell "빌드 번호를 바꿔 다시 올렸습니다. 90일 더 쓸 수 있습니다."
  else say "FAILED, tried again tomorrow"; tell "다시 올리지 못했습니다. $((90 - days))일 뒤 앱이 만료됩니다. 기록: $HOME_DIR/last.log"; exit 1; fi
  ;;
install)
  cp "$SELF" "$HOME_DIR/testflight.sh.new"; chmod 755 "$HOME_DIR/testflight.sh.new"; mv "$HOME_DIR/testflight.sh.new" "$HOME_DIR/testflight.sh"
  plist=$HOME/Library/LaunchAgents/$LABEL.plist
  cat > "$plist" <<X
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>$LABEL</string>
<key>ProgramArguments</key><array><string>/bin/zsh</string><string>$HOME_DIR/testflight.sh</string><string>renew</string></array>
<key>StartCalendarInterval</key><dict><key>Hour</key><integer>13</integer><key>Minute</key><integer>17</integer></dict>
<key>StandardOutPath</key><string>$HOME_DIR/renew.log</string><key>StandardErrorPath</key><string>$HOME_DIR/renew.log</string>
</dict></plist>
X
  launchctl bootout gui/$UID/$LABEL 2>/dev/null || true
  launchctl bootstrap gui/$UID "$plist"; say "installed, every day at 13:17"
  ;;
status)
  days=$(age)
  if (( days < 0 )); then echo "nothing uploaded yet"; else echo "last upload: build $(<"$HOME_DIR/number"), $days days ago; again in $((DUE_DAYS - days)) days"; fi
  launchctl print gui/$UID/$LABEL >/dev/null 2>&1 && echo "runs every day" || echo "not installed"
  ;;
*) sed -n '2,20p' "$SELF"; exit 2 ;;
esac
