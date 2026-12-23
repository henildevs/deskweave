# dmg.sh <Deskweave.app>: makes Deskweave.dmg: the app on the left, Applications on the right
set -e
mkdir image; ditto "$1" image/Deskweave.app; ln -s /Applications image/Applications
for i in 1 2 3; do hdiutil create -quiet -volname Deskweave -srcfolder image -fs HFS+ -format UDRW -ov rw.dmg && break; sleep 5; done
hdiutil attach -quiet -noautoopen rw.dmg
osascript <<'A' || echo "no places for the icons"
with timeout of 60 seconds
tell application "Finder" to tell disk "Deskweave"
  open
  set w to container window
  set current view of w to icon view
  set toolbar visible of w to false
  set statusbar visible of w to false
  set bounds of w to {300, 200, 860, 560}
  set o to icon view options of w
  set arrangement of o to not arranged
  set icon size of o to 112
  set text size of o to 14
  set position of item "Deskweave.app" of w to {150, 160}
  set position of item "Applications" of w to {410, 160}
  update without registering applications
  delay 2
  close
end tell
end timeout
A
sync; for i in 1 2 3 4 5; do hdiutil detach -quiet /Volumes/Deskweave && break; sleep 3; done
hdiutil convert -quiet rw.dmg -format UDZO -imagekey zlib-level=9 -ov -o Deskweave.dmg; rm -r rw.dmg image
hdiutil verify -quiet Deskweave.dmg && echo "image whole"; ls -l Deskweave.dmg
