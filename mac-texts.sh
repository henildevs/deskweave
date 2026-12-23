#!/bin/bash
# Only on a Mac of GitHub: what does macOS say about the downloaded image? Reads the texts, takes pictures.
set +e
mkdir -p shots
ask() { perl -e 'alarm shift; exec @ARGV' 40 osascript -e "$1" 2>&1; }
say() { # every text and button of the windows of a process
  echo "--- $1"
  ask "tell application \"System Events\" to tell process \"$1\"
    set found to \"\"
    repeat with w in windows
      set found to found & \"[\" & (name of w as text) & \"] \"
      repeat with e in (entire contents of w)
        try
          set r to role of e
          if r is \"AXStaticText\" then set found to found & \"TEXT: \" & (value of e as text) & linefeed
          if r is \"AXButton\" then set found to found & \"BUTTON: \" & (name of e as text) & \" / \" & (description of e as text) & linefeed
        end try
      end repeat
    end repeat
    return found
  end tell"
}
press() { ask "tell application \"System Events\" to tell process \"$1\"
    repeat with w in windows
      repeat with e in (entire contents of w)
        try
          if role of e is \"AXButton\" and name of e is \"$2\" then
            click e
            return \"pressed $2\"
          end if
        end try
      end repeat
    end repeat
    return \"no $2\"
  end tell"; }
shot() { screencapture -x "shots/$1.png"; }
sw_vers
xattr -w com.apple.quarantine "0083;$(printf %x "$(date +%s)");Safari;" image/deskweave-mac-universal.dmg
cp image/deskweave-mac-universal.dmg ~/Downloads/
open ~/Downloads/deskweave-mac-universal.dmg; sleep 10; shot 1-image; say Finder | head -20
ls /Volumes
ditto /Volumes/Weave/Weave.app /Applications/Weave.app
xattr /Applications/Weave.app
hdiutil detach /Volumes/Weave
( open /Applications/Weave.app & ); sleep 12; shot 2-stopped
say CoreServicesUIAgent
press CoreServicesUIAgent Done; sleep 2
open "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Security"; sleep 12; shot 3-settings
say "System Settings" | grep -i -B3 -A3 'weave\|anyway'
press "System Settings" "Open Anyway"; sleep 5; shot 4-again
say CoreServicesUIAgent
press CoreServicesUIAgent "Open Anyway"; sleep 5; shot 5-password
say SecurityAgent; say CoreServicesUIAgent
sips -Z 1400 shots/*.png > /dev/null
exit 0
